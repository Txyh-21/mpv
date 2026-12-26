//! Shared Windows networking primitives:
//! - Reading Windows IE/HKCU system proxy settings (with `socks5h://` remote DNS)
//! - WinHTTP RAII handle wrappers + TLS 1.2/1.3 enablement + error-propagating chunk reader
//! - Safe `std::process::Command` `curl.exe` execution (used only for SOCKS proxy fallback)

use std::io::Read;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{GetLastError, GlobalFree, ERROR_INSUFFICIENT_BUFFER};
use windows_sys::Win32::Networking::WinHttp::{
    WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpCrackUrl,
    WinHttpGetIEProxyConfigForCurrentUser, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts, URL_COMPONENTS,
    WINHTTP_ACCESS_TYPE_NAMED_PROXY, WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_ADDREQ_FLAG_ADD,
    WINHTTP_ADDREQ_FLAG_REPLACE, WINHTTP_CURRENT_USER_IE_PROXY_CONFIG, WINHTTP_DISABLE_REDIRECTS,
    WINHTTP_FLAG_SECURE, WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2, WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3,
    WINHTTP_INTERNET_SCHEME_HTTP, WINHTTP_INTERNET_SCHEME_HTTPS, WINHTTP_OPTION_DISABLE_FEATURE,
    WINHTTP_OPTION_SECURE_PROTOCOLS, WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_CONTENT_RANGE,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_LOCATION, WINHTTP_QUERY_STATUS_CODE,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY_CURRENT_USER, KEY_READ, REG_DWORD,
    REG_EXPAND_SZ, REG_SZ,
};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

use super::{from_wide_ptr, from_wide_slice, to_wide};

/// RAII wrapper for WinHTTP `HINTERNET` handles.
pub struct WinHttpHandle(pub *mut core::ffi::c_void);

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                WinHttpCloseHandle(self.0);
            }
            self.0 = null_mut();
        }
    }
}

fn parse_proxy_setting(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }

    // Handle "http=127.0.0.1:7890;https=127.0.0.1:7890;socks=127.0.0.1:7891" format
    let chosen = if s.contains('=') {
        let mut https_val = None;
        let mut http_val = None;
        let mut socks_val = None;
        for part in s.split(';') {
            let p = part.trim();
            if let Some((k, v)) = p.split_once('=') {
                let k = k.trim();
                let v = v.trim();
                if v.is_empty() {
                    continue;
                }
                if k.eq_ignore_ascii_case("https") {
                    https_val = Some(v);
                } else if k.eq_ignore_ascii_case("http") {
                    http_val = Some(v);
                } else if k.eq_ignore_ascii_case("socks") {
                    socks_val = Some(v);
                }
            }
        }
        if let Some(v) = https_val.or(http_val) {
            v.to_string()
        } else if let Some(v) = socks_val {
            if v.contains("://") {
                v.to_string()
            } else {
                // Use socks5h:// so DNS resolves through the proxy (prevents local DNS poisoning).
                format!("socks5h://{v}")
            }
        } else {
            return None;
        }
    } else {
        s.to_string()
    };

    let chosen = chosen.trim().to_string();
    if chosen.is_empty() {
        None
    } else {
        Some(chosen)
    }
}

/// Reads the Windows IE/HKCU system proxy if enabled.
pub fn read_system_proxy() -> Option<String> {
    unsafe {
        // Primary: WinHttpGetIEProxyConfigForCurrentUser
        let mut ie_cfg: WINHTTP_CURRENT_USER_IE_PROXY_CONFIG = std::mem::zeroed();
        if WinHttpGetIEProxyConfigForCurrentUser(&mut ie_cfg) != 0 {
            let proxy_str = if !ie_cfg.lpszProxy.is_null() {
                Some(from_wide_ptr(ie_cfg.lpszProxy))
            } else {
                None
            };
            if !ie_cfg.lpszAutoConfigUrl.is_null() {
                GlobalFree(ie_cfg.lpszAutoConfigUrl as *mut _);
            }
            if !ie_cfg.lpszProxy.is_null() {
                GlobalFree(ie_cfg.lpszProxy as *mut _);
            }
            if !ie_cfg.lpszProxyBypass.is_null() {
                GlobalFree(ie_cfg.lpszProxyBypass as *mut _);
            }
            if let Some(ref s) = proxy_str {
                if let Some(parsed) = parse_proxy_setting(s) {
                    return Some(parsed);
                }
            }
        }

        // Fallback: HKCU Internet Settings registry
        let subkey = to_wide("Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings");
        let mut hkey = null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return None;
        }

        let mut enable: u32 = 0;
        let mut reg_type: u32 = 0;
        let mut sz = std::mem::size_of::<u32>() as u32;
        let val_enable = to_wide("ProxyEnable");
        let ok = RegQueryValueExW(
            hkey,
            val_enable.as_ptr(),
            null(),
            &mut reg_type,
            &mut enable as *mut u32 as *mut u8,
            &mut sz,
        ) == 0
            && reg_type == REG_DWORD
            && enable != 0;

        if !ok {
            RegCloseKey(hkey);
            return None;
        }

        let mut raw = [0u16; 512];
        let mut raw_bytes = (raw.len() * 2) as u32;
        let val_server = to_wide("ProxyServer");
        let got = RegQueryValueExW(
            hkey,
            val_server.as_ptr(),
            null(),
            &mut reg_type,
            raw.as_mut_ptr() as *mut u8,
            &mut raw_bytes,
        ) == 0
            && (reg_type == REG_SZ || reg_type == REG_EXPAND_SZ)
            && raw_bytes > 0;
        RegCloseKey(hkey);

        if !got {
            return None;
        }
        let wide_len = (raw_bytes as usize / 2).min(raw.len());
        let s = from_wide_slice(&raw[..wide_len]);
        parse_proxy_setting(&s)
    }
}

pub fn is_socks_proxy(proxy: &str) -> bool {
    let low = proxy.trim().to_ascii_lowercase();
    low.starts_with("socks://")
        || low.starts_with("socks4://")
        || low.starts_with("socks4a://")
        || low.starts_with("socks5://")
        || low.starts_with("socks5h://")
}

pub fn strip_proxy_scheme_for_winhttp(proxy: &str) -> String {
    let mut s = proxy.trim();
    for prefix in ["http://", "https://"] {
        if s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
            s = &s[prefix.len()..];
            break;
        }
    }
    s.trim_end_matches(['/', '\\']).to_string()
}

/// Resolves effective proxy given `use_proxy` and optional custom `proxy_url`.
pub enum ResolvedProxy {
    Direct,
    Http(String),  // host:port ready for WinHTTP
    Socks(String), // full socks URL for curl.exe fallback
}

pub fn resolve_proxy(use_proxy: bool, custom_proxy: &str) -> ResolvedProxy {
    if !use_proxy {
        return ResolvedProxy::Direct;
    }
    let raw = if !custom_proxy.trim().is_empty() {
        custom_proxy.trim().to_string()
    } else if let Some(sys) = read_system_proxy() {
        sys
    } else {
        return ResolvedProxy::Direct;
    };
    if is_socks_proxy(&raw) {
        ResolvedProxy::Socks(raw)
    } else {
        let stripped = strip_proxy_scheme_for_winhttp(&raw);
        if stripped.is_empty() {
            ResolvedProxy::Direct
        } else {
            ResolvedProxy::Http(stripped)
        }
    }
}

pub fn open_winhttp_session(
    user_agent: &str,
    proxy: Option<&str>,
    connect_ms: i32,
    send_ms: i32,
    recv_ms: i32,
) -> Result<WinHttpHandle, u32> {
    let ua_w = to_wide(user_agent);
    let (access_type, proxy_w) = match proxy {
        Some(p) if !p.is_empty() => (WINHTTP_ACCESS_TYPE_NAMED_PROXY, Some(to_wide(p))),
        _ => (WINHTTP_ACCESS_TYPE_NO_PROXY, None),
    };
    let h = unsafe {
        WinHttpOpen(
            ua_w.as_ptr(),
            access_type,
            proxy_w.as_ref().map_or(null(), |v| v.as_ptr()),
            null(),
            0,
        )
    };
    if h.is_null() {
        return Err(unsafe { GetLastError() });
    }
    let handle = WinHttpHandle(h);
    unsafe {
        WinHttpSetTimeouts(handle.0, connect_ms, connect_ms, send_ms, recv_ms);
        let tls_all = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
        if WinHttpSetOption(
            handle.0,
            WINHTTP_OPTION_SECURE_PROTOCOLS,
            &tls_all as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        ) == 0
        {
            let tls12 = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2;
            WinHttpSetOption(
                handle.0,
                WINHTTP_OPTION_SECURE_PROTOCOLS,
                &tls12 as *const u32 as *const _,
                std::mem::size_of::<u32>() as u32,
            );
        }
    }
    Ok(handle)
}

pub struct CrackedUrl {
    pub is_https: bool,
    pub host: String,
    pub port: u16,
    pub path_and_query: String,
}

pub fn crack_url(url: &str) -> Option<CrackedUrl> {
    let url_w = to_wide(url);
    let mut host_buf = [0u16; 256];
    let mut path_buf = [0u16; 2048];
    let mut extra_buf = [0u16; 1024];
    let mut uc: URL_COMPONENTS = unsafe { std::mem::zeroed() };
    uc.dwStructSize = std::mem::size_of::<URL_COMPONENTS>() as u32;
    uc.lpszHostName = host_buf.as_mut_ptr();
    uc.dwHostNameLength = (host_buf.len() - 1) as u32;
    uc.lpszUrlPath = path_buf.as_mut_ptr();
    uc.dwUrlPathLength = (path_buf.len() - 1) as u32;
    uc.lpszExtraInfo = extra_buf.as_mut_ptr();
    uc.dwExtraInfoLength = (extra_buf.len() - 1) as u32;

    if unsafe { WinHttpCrackUrl(url_w.as_ptr(), 0, 0, &mut uc) } == 0 {
        return None;
    }
    if uc.nScheme != WINHTTP_INTERNET_SCHEME_HTTP && uc.nScheme != WINHTTP_INTERNET_SCHEME_HTTPS {
        return None;
    }
    let host = from_wide_slice(&host_buf);
    if host.is_empty() {
        return None;
    }
    let mut path = from_wide_slice(&path_buf);
    let extra = from_wide_slice(&extra_buf);
    if path.is_empty() {
        path.push('/');
    }
    path.push_str(&extra);
    Some(CrackedUrl {
        is_https: uc.nScheme == WINHTTP_INTERNET_SCHEME_HTTPS,
        host,
        port: uc.nPort,
        path_and_query: path,
    })
}

pub enum ReadChunkError<E> {
    WinHttp(u32),
    Callback(E),
}

/// WinHTTP request wrapper. Fields are declared child-before-parent so `Drop` closes
/// `request`, then `_connect`, then `_session`.
pub struct WinHttpRequest {
    pub request: WinHttpHandle,
    _connect: WinHttpHandle,
    _session: WinHttpHandle,
}

impl WinHttpRequest {
    pub fn open(
        user_agent: &str,
        proxy: Option<&str>,
        method: &str,
        url: &str,
        disable_redirects: bool,
        connect_ms: i32,
        send_ms: i32,
        recv_ms: i32,
    ) -> Result<Self, u32> {
        let cracked = crack_url(url).ok_or(87u32)?;
        let session = open_winhttp_session(user_agent, proxy, connect_ms, send_ms, recv_ms)?;

        let host_w = to_wide(&cracked.host);
        let h_conn = unsafe { WinHttpConnect(session.0, host_w.as_ptr(), cracked.port, 0) };
        if h_conn.is_null() {
            return Err(unsafe { GetLastError() });
        }
        let connect = WinHttpHandle(h_conn);

        let method_w = to_wide(method);
        let path_w = to_wide(&cracked.path_and_query);
        let flags = if cracked.is_https {
            WINHTTP_FLAG_SECURE
        } else {
            0
        };
        let h_req = unsafe {
            WinHttpOpenRequest(
                connect.0,
                method_w.as_ptr(),
                path_w.as_ptr(),
                null(),
                null(),
                null(),
                flags,
            )
        };
        if h_req.is_null() {
            return Err(unsafe { GetLastError() });
        }
        let request = WinHttpHandle(h_req);

        if disable_redirects {
            let opt = WINHTTP_DISABLE_REDIRECTS;
            unsafe {
                WinHttpSetOption(
                    request.0,
                    WINHTTP_OPTION_DISABLE_FEATURE,
                    &opt as *const u32 as *const _,
                    std::mem::size_of::<u32>() as u32,
                );
            }
        }

        Ok(Self {
            request,
            _connect: connect,
            _session: session,
        })
    }

    pub fn add_headers(&self, headers: &str) -> Result<(), u32> {
        let hdr_w = to_wide(headers);
        let ok = unsafe {
            WinHttpAddRequestHeaders(
                self.request.0,
                hdr_w.as_ptr(),
                u32::MAX,
                WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
            )
        };
        if ok == 0 {
            Err(unsafe { GetLastError() })
        } else {
            Ok(())
        }
    }

    pub fn send(&self, headers: Option<&str>, body: &[u8]) -> Result<(), u32> {
        let hdr_w = headers.map(to_wide);
        let (hdr_ptr, hdr_len) = match &hdr_w {
            Some(w) => (w.as_ptr(), u32::MAX),
            None => (null(), 0),
        };
        let (body_ptr, body_len) = if body.is_empty() {
            (null_mut(), 0)
        } else {
            (body.as_ptr() as *mut _, body.len() as u32)
        };
        unsafe {
            if WinHttpSendRequest(
                self.request.0,
                hdr_ptr,
                hdr_len,
                body_ptr,
                body_len,
                body_len,
                0,
            ) == 0
            {
                return Err(GetLastError());
            }
            if WinHttpReceiveResponse(self.request.0, null_mut()) == 0 {
                return Err(GetLastError());
            }
        }
        Ok(())
    }

    pub fn status_code(&self) -> u32 {
        let mut code: u32 = 0;
        let mut sz = std::mem::size_of::<u32>() as u32;
        unsafe {
            WinHttpQueryHeaders(
                self.request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                null(),
                &mut code as *mut u32 as *mut _,
                &mut sz,
                null_mut(),
            );
        }
        code
    }

    fn query_string_header(&self, info_level: u32, max_bytes: u32) -> Option<String> {
        let mut bytes: u32 = 0;
        unsafe {
            WinHttpQueryHeaders(
                self.request.0,
                info_level,
                null(),
                null_mut(),
                &mut bytes,
                null_mut(),
            );
            if GetLastError() != ERROR_INSUFFICIENT_BUFFER || bytes == 0 || bytes > max_bytes {
                return None;
            }
            let mut buf = vec![0u16; (bytes as usize / 2) + 1];
            if WinHttpQueryHeaders(
                self.request.0,
                info_level,
                null(),
                buf.as_mut_ptr() as *mut _,
                &mut bytes,
                null_mut(),
            ) == 0
            {
                return None;
            }
            let s = from_wide_slice(&buf);
            if s.is_empty() {
                None
            } else {
                Some(s)
            }
        }
    }

    pub fn content_length(&self) -> Option<u64> {
        self.query_string_header(WINHTTP_QUERY_CONTENT_LENGTH, 128)?
            .trim()
            .parse::<u64>()
            .ok()
    }

    pub fn content_range(&self) -> Option<String> {
        self.query_string_header(WINHTTP_QUERY_CONTENT_RANGE, 256)
    }

    pub fn location_header(&self) -> Option<String> {
        self.query_string_header(WINHTTP_QUERY_LOCATION, 16384)
    }

    /// Reads response chunks via a callback `on_chunk(&[u8]) -> Result<bool, E>` (return false to stop cleanly).
    /// Propagates WinHTTP network/timeout errors instead of silently treating them as EOF.
    pub fn read_chunks<E, F>(&self, mut on_chunk: F) -> Result<(), ReadChunkError<E>>
    where
        F: FnMut(&[u8]) -> Result<bool, E>,
    {
        let mut buf = [0u8; 16384];
        loop {
            let mut avail: u32 = 0;
            if unsafe { WinHttpQueryDataAvailable(self.request.0, &mut avail) } == 0 {
                return Err(ReadChunkError::WinHttp(unsafe { GetLastError() }));
            }
            if avail == 0 {
                break;
            }
            while avail > 0 {
                let to_read = (avail as usize).min(buf.len()) as u32;
                let mut got: u32 = 0;
                if unsafe {
                    WinHttpReadData(self.request.0, buf.as_mut_ptr() as *mut _, to_read, &mut got)
                } == 0
                {
                    return Err(ReadChunkError::WinHttp(unsafe { GetLastError() }));
                }
                if got == 0 {
                    break;
                }
                avail = avail.saturating_sub(got);
                match on_chunk(&buf[..got as usize]) {
                    Ok(true) => {}
                    Ok(false) => return Ok(()),
                    Err(e) => return Err(ReadChunkError::Callback(e)),
                }
            }
        }
        Ok(())
    }

    pub fn read_all(&self) -> Result<Vec<u8>, u32> {
        let mut out = Vec::new();
        match self.read_chunks::<(), _>(|c| {
            out.extend_from_slice(c);
            Ok(true)
        }) {
            Ok(()) => Ok(out),
            Err(ReadChunkError::WinHttp(code)) => Err(code),
            Err(ReadChunkError::Callback(())) => Ok(out),
        }
    }
}

/// Runs `curl.exe` hidden with safe OS argv quoting, capturing stdout (and optionally stderr)
/// with a hard wall-clock deadline so a hung proxy cannot block forever.
pub fn run_curl_capture(
    args: &[&str],
    timeout_ms: u32,
    capture_stderr: bool,
) -> Option<(Vec<u8>, i32)> {
    let mut cmd = Command::new("curl.exe");
    cmd.creation_flags(CREATE_NO_WINDOW)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(if capture_stderr {
            Stdio::piped()
        } else {
            Stdio::null()
        });

    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let stderr = child.stderr.take();

    let out_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut reader = stdout;
        let _ = reader.read_to_end(&mut buf);
        buf
    });
    let err_handle = stderr.map(|mut s| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            buf
        })
    });

    let deadline = Instant::now() + Duration::from_millis(timeout_ms as u64);
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };

    let mut out = out_handle.join().unwrap_or_default();
    if let Some(eh) = err_handle {
        let err_bytes = eh.join().unwrap_or_default();
        out.extend_from_slice(&err_bytes);
    }

    let st = status?;
    Some((out, st.code().unwrap_or(1)))
}

/// Runs `curl.exe` hidden for long-running downloads with cancellation + periodic tick callback.
pub fn run_curl_cancellable<F>(
    args: &[&str],
    cancel: &AtomicBool,
    timeout_ms: u32,
    mut on_tick: F,
) -> Result<i32, String>
where
    F: FnMut(),
{
    let mut cmd = Command::new("curl.exe");
    cmd.creation_flags(CREATE_NO_WINDOW)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("无法启动系统 curl.exe（SOCKS 代理回退）：{e}"))?;
    let stderr = child.stderr.take();
    let err_handle = stderr.map(|mut s| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).trim().to_string()
        })
    });

    let deadline = Instant::now() + Duration::from_millis(timeout_ms as u64);
    let mut cancelled = false;
    let mut timed_out = false;
    let exit_code = loop {
        on_tick();
        if cancel.load(Ordering::Relaxed) {
            cancelled = true;
            let _ = child.kill();
            let _ = child.wait();
            break -1;
        }
        match child.try_wait() {
            Ok(Some(st)) => break st.code().unwrap_or(1),
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break -1;
                }
                std::thread::sleep(Duration::from_millis(150));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("等待 curl.exe 失败：{e}"));
            }
        }
    };

    let err_msg = err_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    if cancelled {
        return Err("已取消下载，已保留已下载部分，下次可断点续传。".to_string());
    }
    if timed_out {
        return Err("通过 SOCKS 代理下载超时，已保留进度，下次可断点续传。".to_string());
    }
    if exit_code != 0 && !err_msg.is_empty() {
        return Err(format!("SOCKS 代理下载失败 (curl 退出码 {exit_code})：{err_msg}"));
    }
    Ok(exit_code)
}
