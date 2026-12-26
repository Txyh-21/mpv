//! Windows WinHTTP networking for the self-updater:
//! - Fast single-request `/releases/latest` redirect check (no API rate-limit burn)
//! - GitHub Releases API fallback if standard asset URL is absent
//! - Native HTTP Range resumable ZIP download with 3-attempt retry, Content-Range/416 validation,
//!   truncation detection, live progress callback & cancel flag
//! - SOCKS4/5 proxy delegation via hidden `curl.exe` with safe argv quoting, live progress & cancel

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::Deserialize;
use windows_sys::Win32::Networking::WinHttp::ERROR_WINHTTP_TIMEOUT;

use crate::win32::net::{
    resolve_proxy, run_curl_cancellable, run_curl_capture, ReadChunkError, ResolvedProxy,
    WinHttpRequest,
};

use super::core::{compute_file_sha256_hex, extract_tag_from_location, parse_sha256sums};

const USER_AGENT: &str = "mpv-zh-CN-updater";

#[derive(Debug, Clone)]
pub enum CheckStatus {
    Ok { latest_tag: String },
    RateLimit { http_code: u32, message: String },
    Error { message: String },
}

#[derive(Debug, Clone)]
pub struct ReleaseAssets {
    pub tag_name: String,
    pub zip_name: String,
    pub zip_url: String,
    pub zip_size: u64,
    pub sha_url: Option<String>,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

fn rate_limit_msg(code: u32) -> String {
    format!("请求频率超限（HTTP {code}），请稍后重试或切换代理节点。")
}

fn http_err_msg(code: u32) -> String {
    format!("获取最新版本信息失败（HTTP {code}），请检查网络或代理设置。")
}

/// Fast single-request check against `https://github.com/<repo>/releases/latest` (reads 302 Location).
pub fn check_latest_tag(repo: &str, use_proxy: bool, custom_proxy: &str) -> CheckStatus {
    let url = format!("https://github.com/{repo}/releases/latest");
    match resolve_proxy(use_proxy, custom_proxy) {
        ResolvedProxy::Socks(socks) => check_via_curl_socks(&url, &socks),
        ResolvedProxy::Http(proxy) => check_via_winhttp(&url, Some(&proxy)),
        ResolvedProxy::Direct => check_via_winhttp(&url, None),
    }
}

fn check_via_winhttp(url: &str, proxy: Option<&str>) -> CheckStatus {
    let req = match WinHttpRequest::open(USER_AGENT, proxy, "GET", url, true, 6000, 6000, 8000) {
        Ok(r) => r,
        Err(_) => {
            return CheckStatus::Error {
                message: "无法连接到 github.com，请检查网络或切换「启用更新代理」后重试。".into(),
            };
        }
    };

    if let Err(ec) = req.send(None, &[]) {
        let message = if ec == ERROR_WINHTTP_TIMEOUT {
            "连接 GitHub 超时，请检查网络或切换「启用更新代理」后重试。"
        } else {
            "无法连接到 GitHub，请检查网络或切换「启用更新代理」后重试。"
        };
        return CheckStatus::Error {
            message: message.into(),
        };
    }

    let code = req.status_code();
    if code == 403 || code == 429 {
        return CheckStatus::RateLimit {
            http_code: code,
            message: rate_limit_msg(code),
        };
    }

    if let Some(loc) = req.location_header() {
        if let Some(tag) = extract_tag_from_location(&loc) {
            return CheckStatus::Ok { latest_tag: tag };
        }
    }

    CheckStatus::Error {
        message: http_err_msg(code),
    }
}

fn check_via_curl_socks(url: &str, socks_proxy: &str) -> CheckStatus {
    let ua_hdr = format!("User-Agent: {USER_AGENT}");
    let args = [
        "-s",
        "--connect-timeout",
        "10",
        "--max-time",
        "12",
        "-o",
        "NUL",
        "-w",
        "%{http_code}\n%{redirect_url}",
        "-H",
        &ua_hdr,
        "-x",
        socks_proxy,
        url,
    ];
    let Some((out, exit_code)) = run_curl_capture(&args, 15000, false) else {
        return CheckStatus::Error {
            message: "无法启动 curl.exe 使用 SOCKS 代理检查更新。".into(),
        };
    };
    if exit_code != 0 || out.is_empty() {
        return CheckStatus::Error {
            message: "无法连接到 GitHub，请检查网络或代理设置后重试。".into(),
        };
    }
    let text = String::from_utf8_lossy(&out);
    let mut lines = text.lines();
    let code = lines
        .next()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0);
    if code == 403 || code == 429 {
        return CheckStatus::RateLimit {
            http_code: code,
            message: rate_limit_msg(code),
        };
    }
    if let Some(redir) = lines.next() {
        if let Some(tag) = extract_tag_from_location(redir.trim()) {
            return CheckStatus::Ok { latest_tag: tag };
        }
    }
    CheckStatus::Error {
        message: http_err_msg(code),
    }
}

/// Resolves the ZIP & SHA256SUMS download URLs for `latest_tag` (HEAD direct URL first, API fallback).
pub fn resolve_release_assets(
    repo: &str,
    latest_tag: &str,
    use_proxy: bool,
    custom_proxy: &str,
) -> Result<ReleaseAssets, String> {
    let zip_name = format!("mpv-zh-CN-{latest_tag}-win64.zip");
    let zip_url = format!("https://github.com/{repo}/releases/download/{latest_tag}/{zip_name}");
    let sha_url = format!("https://github.com/{repo}/releases/download/{latest_tag}/SHA256SUMS.txt");

    let resolved = resolve_proxy(use_proxy, custom_proxy);
    // 1. Try HEAD on standard release zip URL (follows redirects automatically)
    if let ResolvedProxy::Direct | ResolvedProxy::Http(_) = &resolved {
        let proxy = match &resolved {
            ResolvedProxy::Http(p) => Some(p.as_str()),
            _ => None,
        };
        if let Ok(req) =
            WinHttpRequest::open(USER_AGENT, proxy, "HEAD", &zip_url, false, 10000, 10000, 15000)
        {
            if req.send(None, &[]).is_ok() && (200..300).contains(&req.status_code()) {
                let sz = req.content_length().unwrap_or(0);
                if sz > 0 {
                    return Ok(ReleaseAssets {
                        tag_name: latest_tag.to_string(),
                        zip_name,
                        zip_url,
                        zip_size: sz,
                        sha_url: Some(sha_url),
                    });
                }
            }
        }
    } else if let ResolvedProxy::Socks(socks) = &resolved {
        let ua_hdr = format!("User-Agent: {USER_AGENT}");
        // Use -f so 404 fails and falls back to the GitHub Releases API
        let args = [
            "-fsSLI",
            "--connect-timeout",
            "10",
            "--max-time",
            "12",
            "-H",
            &ua_hdr,
            "-x",
            socks,
            &zip_url,
        ];
        if let Some((out, 0)) = run_curl_capture(&args, 15000, false) {
            let text = String::from_utf8_lossy(&out);
            let mut last_cl = 0u64;
            for line in text.lines() {
                if let Some((k, v)) = line.split_once(':') {
                    if k.trim().eq_ignore_ascii_case("content-length") {
                        if let Ok(n) = v.trim().parse::<u64>() {
                            last_cl = n;
                        }
                    }
                }
            }
            if last_cl > 0 {
                return Ok(ReleaseAssets {
                    tag_name: latest_tag.to_string(),
                    zip_name,
                    zip_url,
                    zip_size: last_cl,
                    sha_url: Some(sha_url),
                });
            }
        }
    }

    // 2. Fallback to GitHub Releases API (for non-standard zip filenames)
    let api_url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let body = fetch_text(&api_url, use_proxy, custom_proxy, true)?;
    let rel: GhRelease = serde_json::from_str(&body)
        .map_err(|_| "解析 GitHub Release 元数据失败，请稍后重试。".to_string())?;
    let zip_asset = rel
        .assets
        .iter()
        .find(|a| a.name.to_ascii_lowercase().ends_with(".zip"))
        .ok_or_else(|| format!("最新 Release ({}) 中未找到 Windows 压缩包。", rel.tag_name))?;
    let sha_asset = rel
        .assets
        .iter()
        .find(|a| a.name == "SHA256SUMS.txt")
        .map(|a| a.browser_download_url.clone());

    Ok(ReleaseAssets {
        tag_name: rel.tag_name,
        zip_name: zip_asset.name.clone(),
        zip_url: zip_asset.browser_download_url.clone(),
        zip_size: zip_asset.size,
        sha_url: sha_asset,
    })
}

fn percent_encode_path_segment(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for b in seg.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

#[derive(Deserialize)]
struct GhReleaseNotes {
    #[serde(default)]
    body: String,
}

/// Best-effort fetch of formatted Release Notes for `tag` (only called when an update is found).
pub fn fetch_release_notes(
    repo: &str,
    tag: &str,
    use_proxy: bool,
    custom_proxy: &str,
) -> Option<String> {
    let encoded_tag = percent_encode_path_segment(tag);
    let url = format!("https://api.github.com/repos/{repo}/releases/tags/{encoded_tag}");
    let body = fetch_text_timeout(&url, use_proxy, custom_proxy, true, 6000).ok()?;
    let parsed: GhReleaseNotes = serde_json::from_str(&body).ok()?;
    let summary = super::core::format_release_notes_summary(&parsed.body, 12, 750);
    if summary.is_empty() {
        None
    } else {
        Some(summary)
    }
}

fn fetch_text(
    url: &str,
    use_proxy: bool,
    custom_proxy: &str,
    github_api: bool,
) -> Result<String, String> {
    fetch_text_timeout(url, use_proxy, custom_proxy, github_api, 20000)
}

fn fetch_text_timeout(
    url: &str,
    use_proxy: bool,
    custom_proxy: &str,
    github_api: bool,
    timeout_ms: u32,
) -> Result<String, String> {
    let timeout_sec = ((timeout_ms / 1000).max(4)).to_string();
    match resolve_proxy(use_proxy, custom_proxy) {
        ResolvedProxy::Socks(socks) => {
            let ua_hdr = format!("User-Agent: {USER_AGENT}");
            let mut args = vec![
                "-sSL",
                "--connect-timeout",
                "6",
                "--max-time",
                &timeout_sec,
                "-w",
                "\n%{http_code}",
                "-H",
                &ua_hdr,
            ];
            if github_api {
                args.push("-H");
                args.push("Accept: application/vnd.github+json");
            }
            args.push("-x");
            args.push(&socks);
            args.push(url);

            let Some((out, code)) = run_curl_capture(&args, timeout_ms + 3000, false) else {
                return Err("启动 curl.exe 失败。".into());
            };
            if code != 0 {
                return Err("下载校验/版本信息失败，请检查网络或代理设置。".into());
            }
            let raw = String::from_utf8_lossy(&out);
            let (body, status_str) = raw.rsplit_once('\n').unwrap_or(("", raw.as_ref()));
            let http_code = status_str.trim().parse::<u32>().unwrap_or(0);
            if http_code == 403 || http_code == 429 {
                return Err(rate_limit_msg(http_code));
            }
            if !(200..300).contains(&http_code) {
                return Err(http_err_msg(http_code));
            }
            Ok(body.to_string())
        }
        ResolvedProxy::Direct | ResolvedProxy::Http(_) => {
            let proxy = match resolve_proxy(use_proxy, custom_proxy) {
                ResolvedProxy::Http(p) => Some(p),
                _ => None,
            };
            let t = timeout_ms as i32;
            let req = WinHttpRequest::open(
                USER_AGENT,
                proxy.as_deref(),
                "GET",
                url,
                false,
                t.min(10000),
                t.min(10000),
                t,
            )
            .map_err(|_| "初始化网络请求失败。".to_string())?;
            let hdrs = if github_api {
                Some("Accept: application/vnd.github+json\r\n")
            } else {
                None
            };
            req.send(hdrs, &[])
                .map_err(|_| "连接 GitHub 失败，请检查网络或代理设置。".to_string())?;
            let code = req.status_code();
            if code == 403 || code == 429 {
                return Err(rate_limit_msg(code));
            }
            if !(200..300).contains(&code) {
                return Err(http_err_msg(code));
            }
            let bytes = req
                .read_all()
                .map_err(|e| format!("读取网络响应中断 (WinHTTP {e})，请检查网络后重试。"))?;
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        }
    }
}

/// Parses `Content-Range: bytes */12345` or `Content-Range: bytes 100-199/12345` total length.
fn parse_content_range_total(header: &str) -> Option<u64> {
    let (_, total_str) = header.trim().rsplit_once('/')?;
    total_str.trim().parse::<u64>().ok()
}

fn sleep_cancellable(cancel: &AtomicBool, total_ms: u64) -> bool {
    let mut slept = 0u64;
    while slept < total_ms {
        if cancel.load(Ordering::Acquire) {
            return true;
        }
        let step = (total_ms - slept).min(100);
        std::thread::sleep(Duration::from_millis(step));
        slept += step;
    }
    cancel.load(Ordering::Acquire)
}

/// Downloads `url` to `dest_path` with HTTP Range resume support, 3-attempt automatic retry,
/// truncation validation, and live progress reporting.
pub fn download_file_resumable<F>(
    url: &str,
    dest_path: &Path,
    expected_size: u64,
    allow_resume: bool,
    use_proxy: bool,
    custom_proxy: &str,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<(), String>
where
    F: FnMut(u64, u64),
{
    if let Some(parent) = dest_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| format!("无法创建下载缓存目录：{e}"))?;
    }

    if !allow_resume {
        let _ = fs::remove_file(dest_path);
    }

    const MAX_ATTEMPTS: u32 = 3;
    let mut last_err = String::new();

    for attempt in 1..=MAX_ATTEMPTS {
        if cancel.load(Ordering::Acquire) {
            return Err("已取消更新。当前下载进度已保留，下次将继续断点续传。".into());
        }
        match download_once(
            url,
            dest_path,
            expected_size,
            allow_resume || attempt > 1,
            use_proxy,
            custom_proxy,
            cancel,
            &mut on_progress,
        ) {
            Ok(()) => return Ok(()),
            Err((retryable, msg)) => {
                if cancel.load(Ordering::Acquire) || !retryable || attempt == MAX_ATTEMPTS {
                    return Err(msg);
                }
                last_err = msg;
                if sleep_cancellable(cancel, 2000) {
                    return Err("已取消更新。当前下载进度已保留，下次将继续断点续传。".into());
                }
            }
        }
    }

    Err(last_err)
}

/// Single download attempt. Returns `Err((retryable, message))`.
#[allow(clippy::too_many_arguments)]
fn download_once<F>(
    url: &str,
    dest_path: &Path,
    expected_size: u64,
    allow_resume: bool,
    use_proxy: bool,
    custom_proxy: &str,
    cancel: &AtomicBool,
    on_progress: &mut F,
) -> Result<(), (bool, String)>
where
    F: FnMut(u64, u64),
{
    let mut existing = if allow_resume {
        fs::metadata(dest_path).map(|m| m.len()).unwrap_or(0)
    } else {
        let _ = fs::remove_file(dest_path);
        0
    };

    if allow_resume && existing > 0 && expected_size > 0 {
        if existing == expected_size {
            on_progress(existing, expected_size);
            return Ok(());
        }
        if existing > expected_size {
            let _ = fs::remove_file(dest_path);
            existing = 0;
        }
    }

    match resolve_proxy(use_proxy, custom_proxy) {
        ResolvedProxy::Socks(socks) => {
            let ua_hdr = format!("User-Agent: {USER_AGENT}");
            let dest_str = dest_path.to_string_lossy().into_owned();
            let mut args = vec![
                "-fL",
                "-sS",
                "--connect-timeout",
                "15",
                "--speed-time",
                "30",
                "--speed-limit",
                "1024",
            ];
            if existing > 0 {
                args.push("-C");
                args.push("-");
            }
            args.extend_from_slice(&["-H", &ua_hdr, "-x", &socks, "-o", &dest_str, url]);

            on_progress(existing, expected_size);
            let exit_code = run_curl_cancellable(&args, cancel, 600_000, || {
                let cur = fs::metadata(dest_path).map(|m| m.len()).unwrap_or(existing);
                on_progress(cur, expected_size);
            })
            .map_err(|e| (!cancel.load(Ordering::Acquire), e))?;

            if cancel.load(Ordering::Acquire) {
                return Err((
                    false,
                    "已取消更新。当前下载进度已保留，下次将继续断点续传。".into(),
                ));
            }
            if exit_code != 0 || !dest_path.exists() {
                return Err((
                    true,
                    "下载更新包中断或失败，已保留当前进度，下次检查更新将自动继续。".into(),
                ));
            }
            let final_sz = fs::metadata(dest_path).map(|m| m.len()).unwrap_or(0);
            if expected_size > 0 && final_sz < expected_size {
                return Err((
                    true,
                    format!(
                        "下载更新包未完整（{final_sz}/{expected_size} 字节），已保留进度，正在重试..."
                    ),
                ));
            }
            on_progress(final_sz, expected_size.max(final_sz));
            Ok(())
        }
        ResolvedProxy::Direct | ResolvedProxy::Http(_) => {
            let proxy = match resolve_proxy(use_proxy, custom_proxy) {
                ResolvedProxy::Http(p) => Some(p),
                _ => None,
            };

            let req = WinHttpRequest::open(
                USER_AGENT,
                proxy.as_deref(),
                "GET",
                url,
                false,
                15000,
                15000,
                60000,
            )
            .map_err(|e| (true, format!("初始化下载请求失败 (WinHTTP {e})")))?;

            if existing > 0 {
                let _ = req.add_headers(&format!("Range: bytes={existing}-"));
            }
            req.send(None, &[]).map_err(|e| {
                let msg = if e == ERROR_WINHTTP_TIMEOUT {
                    "下载连接超时，已保留当前进度，下次检查更新将自动续传。".into()
                } else {
                    format!("下载更新包失败 (WinHTTP {e})，已保留当前进度，下次将自动续传。")
                };
                (true, msg)
            })?;

            let code = req.status_code();
            if code == 416 {
                let cr_total = req
                    .content_range()
                    .and_then(|h| parse_content_range_total(&h));
                let known_total = if expected_size > 0 {
                    Some(expected_size)
                } else {
                    cr_total
                };
                if known_total.is_some_and(|t| t > 0 && existing == t) {
                    on_progress(existing, existing);
                    return Ok(());
                }
                // Stale/oversized local partial file -> delete and trigger retry from byte 0
                let _ = fs::remove_file(dest_path);
                return Err((true, "本地缓存大小不一致，正在重新从头下载...".into()));
            }

            if code != 200 && code != 206 {
                return Err((
                    code >= 500 || code == 408 || code == 429,
                    format!("下载更新包失败（HTTP {code}），已保留当前进度，下次将自动续传。"),
                ));
            }

            let mut append_mode = existing > 0 && code == 206;
            if append_mode {
                if let Some(cr) = req.content_range() {
                    let expected_prefix = format!("bytes {existing}-");
                    if !cr.trim().to_ascii_lowercase().starts_with(&expected_prefix) {
                        append_mode = false;
                    }
                }
            }

            let content_len = req.content_length().unwrap_or(0);
            let total = if expected_size > 0 {
                expected_size
            } else if append_mode {
                req.content_range()
                    .and_then(|h| parse_content_range_total(&h))
                    .unwrap_or_else(|| if content_len > 0 { existing + content_len } else { 0 })
            } else {
                content_len
            };

            let mut file = if append_mode {
                OpenOptions::new().create(true).append(true).open(dest_path)
            } else {
                existing = 0;
                OpenOptions::new()
                    .create(true)
                    .write(true)
                    .truncate(true)
                    .open(dest_path)
            }
            .map_err(|e| (false, format!("无法打开下载文件：{e}")))?;

            let mut downloaded = existing;
            on_progress(downloaded, total);

            let read_res = req.read_chunks(|chunk| {
                if cancel.load(Ordering::Acquire) {
                    return Err((
                        false,
                        "已取消更新。当前下载进度已保留，下次将继续断点续传。".to_string(),
                    ));
                }
                file.write_all(chunk)
                    .map_err(|e| (false, format!("写入下载缓存失败：{e}")))?;
                downloaded += chunk.len() as u64;
                on_progress(downloaded, total);
                Ok(true)
            });
            let _ = file.flush();

            match read_res {
                Ok(()) => {
                    if total > 0 && downloaded < total {
                        return Err((
                            true,
                            format!(
                                "下载意外中断（{downloaded}/{total} 字节），已保留当前进度，下次将自动续传。"
                            ),
                        ));
                    }
                    Ok(())
                }
                Err(ReadChunkError::WinHttp(ec)) => {
                    let msg = if ec == ERROR_WINHTTP_TIMEOUT {
                        "下载读取超时，已保留当前进度，下次检查更新将自动续传。".into()
                    } else {
                        format!(
                            "下载传输中断 (WinHTTP {ec})，已保留当前进度，下次检查更新将自动续传。"
                        )
                    };
                    Err((true, msg))
                }
                Err(ReadChunkError::Callback(err)) => Err(err),
            }
        }
    }
}

/// Fetches the expected uppercase SHA-256 digest for `zip_name` from `sha_url` ONCE so retries
/// cannot silently skip verification if the network drops on a second lookup.
pub fn fetch_expected_sha256(
    sha_url: Option<&str>,
    zip_name: &str,
    use_proxy: bool,
    custom_proxy: &str,
) -> Option<String> {
    let url = sha_url?;
    let sums_text = fetch_text(url, use_proxy, custom_proxy, false).ok()?;
    parse_sha256sums(&sums_text, zip_name)
}

/// Verifies `zip_path` against an already-fetched expected SHA-256 digest.
pub fn verify_zip_sha256_against(
    expected: Option<&str>,
    zip_path: &Path,
) -> Result<(bool, String), String> {
    let Some(expected) = expected else {
        return Ok((true, String::new()));
    };
    let actual = compute_file_sha256_hex(zip_path)
        .map_err(|e| format!("计算下载文件 SHA-256 失败：{e}"))?;
    if actual == expected {
        Ok((true, expected.to_string()))
    } else {
        Ok((false, format!("预期: {expected}，实际: {actual}")))
    }
}
