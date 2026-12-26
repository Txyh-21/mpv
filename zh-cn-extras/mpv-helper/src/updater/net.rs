//! Windows WinHTTP networking for the self-updater:
//! - Fast single-request `/releases/latest` redirect check (no API rate-limit burn)
//! - GitHub Releases API fallback if standard asset URL is absent
//! - Native HTTP Range resumable ZIP download with live progress callback & cancel flag
//! - SOCKS4/5 proxy delegation via hidden `curl.exe`

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Deserialize;
use windows_sys::Win32::Networking::WinHttp::ERROR_WINHTTP_TIMEOUT;

use crate::win32::net::{resolve_proxy, run_hidden_cmd_capture, ResolvedProxy, WinHttpRequest};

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
    let cmd = format!(
        "curl.exe -s --max-time 12 -o NUL -w \"%{{http_code}}\\n%{{redirect_url}}\" \
         -H \"User-Agent: {USER_AGENT}\" -x \"{socks_proxy}\" \"{url}\""
    );
    let Some((out, exit_code)) = run_hidden_cmd_capture(&cmd, 15000, false) else {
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
    // 1. Try HEAD on standard release zip URL (follows redirects automatically via WinHTTP)
    if let ResolvedProxy::Direct | ResolvedProxy::Http(_) = &resolved {
        let proxy = match &resolved {
            ResolvedProxy::Http(p) => Some(p.as_str()),
            _ => None,
        };
        if let Ok(req) = WinHttpRequest::open(USER_AGENT, proxy, "HEAD", &zip_url, false, 10000, 10000, 15000) {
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
        let cmd = format!(
            "curl.exe -sSLI --max-time 12 -H \"User-Agent: {USER_AGENT}\" -x \"{socks}\" \"{zip_url}\""
        );
        if let Some((out, 0)) = run_hidden_cmd_capture(&cmd, 15000, false) {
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

fn fetch_text(
    url: &str,
    use_proxy: bool,
    custom_proxy: &str,
    github_api: bool,
) -> Result<String, String> {
    match resolve_proxy(use_proxy, custom_proxy) {
        ResolvedProxy::Socks(socks) => {
            let accept = if github_api {
                "-H \"Accept: application/vnd.github+json\" "
            } else {
                ""
            };
            let cmd = format!(
                "curl.exe -fsSL --max-time 20 {accept}-H \"User-Agent: {USER_AGENT}\" -x \"{socks}\" \"{url}\""
            );
            let Some((out, code)) = run_hidden_cmd_capture(&cmd, 25000, false) else {
                return Err("启动 curl.exe 失败。".into());
            };
            if code != 0 {
                return Err("下载校验/版本信息失败，请检查网络或代理设置。".into());
            }
            Ok(String::from_utf8_lossy(&out).into_owned())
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
                10000,
                10000,
                20000,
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
            let bytes = req.read_all();
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        }
    }
}

/// Downloads `url` to `dest_path` with HTTP Range resume support and live progress reporting.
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
    if let Some(parent) = dest_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("无法创建下载缓存目录：{e}"))?;
    }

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
            // SOCKS5 resume via curl.exe -C -
            let resume_flag = if existing > 0 { "-C - " } else { "" };
            let cmd = format!(
                "curl.exe -fL --retry 3 --retry-delay 2 {resume_flag}-H \"User-Agent: {USER_AGENT}\" \
                 -x \"{socks}\" -o \"{}\" \"{url}\"",
                dest_path.display()
            );
            on_progress(existing, expected_size);
            let Some((_, code)) = run_hidden_cmd_capture(&cmd, 600_000, false) else {
                return Err("无法启动 curl.exe 通过 SOCKS 代理下载更新包。".into());
            };
            if cancel.load(Ordering::Relaxed) {
                return Err("已取消更新。当前下载进度已保留，下次将继续断点续传。".into());
            }
            if code != 0 || !dest_path.exists() {
                return Err("下载更新包中断或失败，已保留当前进度，下次检查更新将自动继续。".into());
            }
            let final_sz = fs::metadata(dest_path).map(|m| m.len()).unwrap_or(expected_size);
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
            .map_err(|e| format!("初始化下载请求失败 (WinHTTP {e})"))?;

            let range_hdr = if existing > 0 {
                Some(format!("Range: bytes={existing}-\r\n"))
            } else {
                None
            };
            req.send(range_hdr.as_deref(), &[]).map_err(|e| {
                if e == ERROR_WINHTTP_TIMEOUT {
                    "下载连接超时，已保留当前进度，下次检查更新将自动续传。".into()
                } else {
                    format!("下载更新包失败 (WinHTTP {e})，已保留当前进度，下次将自动续传。")
                }
            })?;

            let code = req.status_code();
            if code == 416 && expected_size > 0 && existing == expected_size {
                on_progress(existing, expected_size);
                return Ok(());
            }

            let append_mode = existing > 0 && code == 206;
            if code != 200 && code != 206 {
                return Err(format!(
                    "下载更新包失败（HTTP {code}），已保留当前进度，下次将自动续传。"
                ));
            }

            let content_len = req.content_length().unwrap_or(0);
            let total = if expected_size > 0 {
                expected_size
            } else if append_mode && content_len > 0 {
                existing + content_len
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
            .map_err(|e| format!("无法打开下载文件：{e}"))?;

            let mut downloaded = existing;
            on_progress(downloaded, total);

            req.read_chunks(|chunk| {
                if cancel.load(Ordering::Relaxed) {
                    return Err("已取消更新。当前下载进度已保留，下次将继续断点续传。".to_string());
                }
                file.write_all(chunk)
                    .map_err(|e| format!("写入下载缓存失败：{e}"))?;
                downloaded += chunk.len() as u64;
                on_progress(downloaded, total);
                Ok(true)
            })?;
            let _ = file.flush();
            Ok(())
        }
    }
}

/// Verifies `zip_path` against remote `SHA256SUMS.txt`. Returns `Ok(true)` if verified or
/// `SHA256SUMS.txt` is unavailable; returns `Ok(false)` if digest mismatches (caller should re-download).
pub fn verify_zip_sha256(
    sha_url: Option<&str>,
    zip_name: &str,
    zip_path: &Path,
    use_proxy: bool,
    custom_proxy: &str,
) -> Result<(bool, String), String> {
    let Some(url) = sha_url else {
        return Ok((true, String::new()));
    };
    let Ok(sums_text) = fetch_text(url, use_proxy, custom_proxy, false) else {
        // Non-fatal if SHA256SUMS.txt cannot be fetched, matching previous PS1 behavior
        return Ok((true, String::new()));
    };
    let Some(expected) = parse_sha256sums(&sums_text, zip_name) else {
        return Ok((true, String::new()));
    };
    let actual = compute_file_sha256_hex(zip_path)
        .map_err(|e| format!("计算下载文件 SHA-256 失败：{e}"))?;
    if actual == expected {
        Ok((true, expected))
    } else {
        Ok((
            false,
            format!("预期: {expected}，实际: {actual}"),
        ))
    }
}
