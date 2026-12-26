//! Windows WinHTTP OpenAI SSE streaming client, SOCKS `curl.exe` fallback,
//! and incremental atomic subtitle/progress flushing.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Networking::WinHttp::ERROR_WINHTTP_TIMEOUT;

use crate::win32::net::{
    resolve_proxy, run_curl_capture, ReadChunkError, ResolvedProxy, WinHttpRequest,
};
use crate::win32::{replace_file_atomic, write_stdout_utf8};

use super::openai::{
    apply_numbered_translations, count_numbered_lines, parse_chat_response, parse_sse_chunk,
};
use super::subtitle::SubDoc;

pub fn emit_progress(pct: u32, msg: &str) {
    let p = pct.min(100);
    write_stdout_utf8(&format!("PROGRESS\t{p}\t{msg}\n"));
}

pub fn emit_error(msg: &str) {
    write_stdout_utf8(&format!("ERROR\t{msg}\n"));
}

pub struct StreamFlushCtx<'a> {
    pub doc: &'a mut SubDoc,
    pub out_path: &'a Path,
    pub progress_file: Option<&'a Path>,
    pub bilingual: bool,
    pub preserve_ass: bool,
    pub last_flushed: usize,
}

impl<'a> StreamFlushCtx<'a> {
    pub fn flush_if_ready(&mut self, ai_text: &str) {
        if ai_text.is_empty() {
            return;
        }
        apply_numbered_translations(self.doc, ai_text);
        let contig = self.doc.first_missing_index();
        if contig == 0 {
            return;
        }
        let should_flush = (self.last_flushed == 0 && contig >= 10)
            || (contig >= self.last_flushed + 15)
            || (contig >= self.doc.entries.len() && contig > self.last_flushed);
        if !should_flush {
            return;
        }
        if self
            .doc
            .write_atomic(self.out_path, self.bilingual, self.preserve_ass)
            .is_ok()
        {
            self.last_flushed = contig;
            if let Some(pf) = self.progress_file {
                let cov_end_ms = self.doc.entries[contig - 1].end_ms;
                write_progress_file_atomic(pf, contig, self.doc.entries.len(), cov_end_ms);
            }
        }
    }
}

pub fn write_progress_file_atomic(path: &Path, done: usize, total: usize, cov_end_ms: i64) {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        let _ = fs::create_dir_all(parent);
    }
    let mut tmp_name = path.file_name().unwrap_or_default().to_os_string();
    tmp_name.push(".tmp");
    let tmp = path.with_file_name(tmp_name);
    if let Ok(mut f) = File::create(&tmp) {
        if writeln!(f, "{done}\t{total}\t{cov_end_ms}").is_ok() {
            let _ = f.flush();
            drop(f);
            if replace_file_atomic(&tmp, path).is_err() {
                let _ = fs::remove_file(&tmp);
            }
            return;
        }
    }
    let _ = fs::remove_file(&tmp);
}

pub struct ChatResponse {
    pub content: String,
    pub finish_reason: Option<String>,
}

pub fn chat_request(
    endpoint_url: &str,
    api_key: &str,
    use_proxy: bool,
    req_json: &str,
    total_entries: usize,
    base_done: usize,
    mut sctx: Option<&mut StreamFlushCtx<'_>>,
) -> Result<ChatResponse, String> {
    match resolve_proxy(use_proxy, "") {
        ResolvedProxy::Socks(socks) => {
            curl_socks_chat_request(endpoint_url, api_key, &socks, req_json)
        }
        ResolvedProxy::Http(proxy) => winhttp_chat_request(
            endpoint_url,
            api_key,
            Some(&proxy),
            req_json,
            total_entries,
            base_done,
            sctx.as_deref_mut(),
        ),
        ResolvedProxy::Direct => winhttp_chat_request(
            endpoint_url,
            api_key,
            None,
            req_json,
            total_entries,
            base_done,
            sctx.as_deref_mut(),
        ),
    }
}

fn curl_socks_chat_request(
    endpoint_url: &str,
    api_key: &str,
    socks_proxy: &str,
    req_json: &str,
) -> Result<ChatResponse, String> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_req: PathBuf = std::env::temp_dir().join(format!(
        "mpv-ai-sub-req-{}-{stamp}.json",
        std::process::id()
    ));
    fs::write(&tmp_req, req_json.as_bytes()).map_err(|_| "无法写入临时请求文件".to_string())?;

    let auth_hdr = if !api_key.is_empty() {
        Some(format!("Authorization: Bearer {api_key}"))
    } else {
        None
    };
    let data_arg = format!("@{}", tmp_req.display());
    let mut args = vec![
        "-sS",
        "--connect-timeout",
        "30",
        "--max-time",
        "300",
        "-X",
        "POST",
        "--proxy",
        socks_proxy,
        "-H",
        "Content-Type: application/json",
    ];
    if let Some(ref ah) = auth_hdr {
        args.push("-H");
        args.push(ah);
    }
    args.extend_from_slice(&["--data-binary", &data_arg, endpoint_url]);

    let ran = run_curl_capture(&args, 310_000, true);
    let _ = fs::remove_file(&tmp_req);

    let Some((raw, _)) = ran else {
        return Err("启动系统 curl.exe 通过 SOCKS 代理请求失败或超时".into());
    };
    let text = String::from_utf8_lossy(&raw);
    let mut content = String::new();
    let mut finish_reason = None;
    let mut saw_sse = false;

    for line in text.lines() {
        if line.starts_with("data:") {
            saw_sse = true;
            parse_sse_chunk(line, &mut content, &mut finish_reason);
        }
    }

    if saw_sse && !content.is_empty() {
        return Ok(ChatResponse {
            content,
            finish_reason,
        });
    }
    if parse_chat_response(&text, &mut content, &mut finish_reason) && !content.is_empty() {
        return Ok(ChatResponse {
            content,
            finish_reason,
        });
    }
    Err("通过 SOCKS 代理请求 API 失败或返回内容无效".into())
}

#[allow(clippy::too_many_arguments)]
fn process_sse_line(
    line_bytes: &[u8],
    saw_sse: &mut bool,
    content: &mut String,
    finish_reason: &mut Option<String>,
    total_entries: usize,
    base_done: usize,
    last_reported: &mut usize,
    sctx: &mut Option<&mut StreamFlushCtx<'_>>,
) {
    if line_bytes.is_empty() {
        return;
    }
    let line = String::from_utf8_lossy(line_bytes);
    if line.starts_with("data:") {
        *saw_sse = true;
        if parse_sse_chunk(&line, content, finish_reason) {
            let cur_lines = count_numbered_lines(content);
            if total_entries > 0 && cur_lines >= *last_reported + 8 {
                *last_reported = cur_lines;
                let done_now = (base_done + cur_lines).min(total_entries);
                let pct = ((done_now * 95) / total_entries) as u32;
                emit_progress(pct, &format!("AI 翻译中 ({done_now}/{total_entries})"));
                if let Some(ctx) = sctx.as_deref_mut() {
                    ctx.flush_if_ready(content);
                }
            }
        }
    }
}

fn winhttp_chat_request(
    endpoint_url: &str,
    api_key: &str,
    proxy: Option<&str>,
    req_json: &str,
    total_entries: usize,
    base_done: usize,
    mut sctx: Option<&mut StreamFlushCtx<'_>>,
) -> Result<ChatResponse, String> {
    let req = WinHttpRequest::open(
        "mpv-ai-sub/1.0",
        proxy,
        "POST",
        endpoint_url,
        false,
        30_000,
        60_000,
        300_000,
    )
    .map_err(|ec| format!("初始化 API 连接失败 (WinHTTP {ec})"))?;

    let mut headers = String::from(
        "Content-Type: application/json\r\nAccept: text/event-stream, application/json\r\n",
    );
    if !api_key.is_empty() {
        headers.push_str("Authorization: Bearer ");
        headers.push_str(api_key);
        headers.push_str("\r\n");
    }

    req.send(Some(&headers), req_json.as_bytes()).map_err(|ec| {
        if ec == ERROR_WINHTTP_TIMEOUT {
            "请求超时，请检查网络、代理或模型响应速度".to_string()
        } else {
            format!("网络请求失败 (WinHTTP {ec})，请检查网络或代理设置")
        }
    })?;

    let status_code = req.status_code();
    let mut raw_resp = Vec::new();
    let mut line_buf = Vec::new();
    let mut content = String::new();
    let mut finish_reason = None;
    let mut saw_sse = false;
    let mut last_reported = 0usize;

    let read_res = req.read_chunks::<(), _>(|chunk| {
        raw_resp.extend_from_slice(chunk);
        if (200..300).contains(&status_code) {
            for &b in chunk {
                if b == b'\r' {
                    continue;
                }
                if b == b'\n' {
                    process_sse_line(
                        &line_buf,
                        &mut saw_sse,
                        &mut content,
                        &mut finish_reason,
                        total_entries,
                        base_done,
                        &mut last_reported,
                        &mut sctx,
                    );
                    line_buf.clear();
                } else {
                    line_buf.push(b);
                }
            }
        }
        Ok(true)
    });

    // Flush any trailing SSE line without a final newline at EOF
    if (200..300).contains(&status_code) && !line_buf.is_empty() {
        process_sse_line(
            &line_buf,
            &mut saw_sse,
            &mut content,
            &mut finish_reason,
            total_entries,
            base_done,
            &mut last_reported,
            &mut sctx,
        );
        line_buf.clear();
    }

    if !(200..300).contains(&status_code) {
        return Err(match status_code {
            401 | 403 => format!("API 鉴权失败 (HTTP {status_code})，请检查 API Key"),
            429 => "API 请求频率或额度超限 (HTTP 429)".into(),
            404 => "API 接口地址或模型不存在 (HTTP 404)".into(),
            _ => format!("API 返回错误 (HTTP {status_code})"),
        });
    }

    if let Err(ReadChunkError::WinHttp(ec)) = read_res {
        if ec == ERROR_WINHTTP_TIMEOUT {
            return Err("流式响应超时，请检查网络、代理或模型响应速度".into());
        }
        if content.is_empty() || finish_reason.is_none() {
            return Err(format!("读取 API 响应中断 (WinHTTP {ec})，请检查网络或代理设置"));
        }
    }

    if !saw_sse && !raw_resp.is_empty() {
        let body = String::from_utf8_lossy(&raw_resp);
        if !parse_chat_response(&body, &mut content, &mut finish_reason) {
            return Err("无法解析 API 返回内容，请检查模型与接口兼容性".into());
        }
    }

    if content.is_empty() {
        return Err("API 返回内容为空".into());
    }

    Ok(ChatResponse {
        content,
        finish_reason,
    })
}
