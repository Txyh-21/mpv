//! Shared Windows networking primitives:
//! - Reading Windows HKCU system proxy settings
//! - WinHTTP RAII handle wrappers + TLS 1.2/1.3 enablement
//! - Hidden subprocess capture (used only for SOCKS proxy delegation to system curl.exe)

use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, SetHandleInformation, ERROR_INSUFFICIENT_BUFFER, HANDLE,
    HANDLE_FLAG_INHERIT,
};
use windows_sys::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpCrackUrl, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts, URL_COMPONENTS,
    WINHTTP_ACCESS_TYPE_NAMED_PROXY, WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_DISABLE_REDIRECTS,
    WINHTTP_FLAG_SECURE, WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2, WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3,
    WINHTTP_INTERNET_SCHEME_HTTPS, WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_OPTION_SECURE_PROTOCOLS,
    WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_LOCATION,
    WINHTTP_QUERY_STATUS_CODE,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::ReadFile;
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY_CURRENT_USER, KEY_READ, REG_DWORD, REG_SZ,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, GetExitCodeProcess, WaitForSingleObject, CREATE_NO_WINDOW,
    PROCESS_INFORMATION, STARTF_USESHOWWINDOW, STARTF_USESTDHANDLES, STARTUPINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

use super::{from_wide_slice, to_wide};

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

/// Reads the Windows HKCU Internet Settings proxy if `ProxyEnable == 1`.
pub fn read_system_proxy() -> Option<String> {
    unsafe {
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
            && reg_type == REG_SZ
            && raw_bytes > 0;
        RegCloseKey(hkey);

        if !got {
            return None;
        }
        let s = from_wide_slice(&raw);
        let s = s.trim();
        if s.is_empty() {
            return None;
        }

        // Handle "http=127.0.0.1:7890;https=127.0.0.1:7890" format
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
                    format!("socks5://{v}")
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
    s.trim_end_matches('/').to_string()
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
    let host = from_wide_slice(&host_buf);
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

pub struct WinHttpRequest {
    _session: WinHttpHandle,
    _connect: WinHttpHandle,
    pub request: WinHttpHandle,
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
            _session: session,
            _connect: connect,
            request,
        })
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

    pub fn content_length(&self) -> Option<u64> {
        let mut bytes: u32 = 0;
        unsafe {
            WinHttpQueryHeaders(
                self.request.0,
                WINHTTP_QUERY_CONTENT_LENGTH,
                null(),
                null_mut(),
                &mut bytes,
                null_mut(),
            );
            if GetLastError() != ERROR_INSUFFICIENT_BUFFER || bytes == 0 || bytes > 128 {
                return None;
            }
            let mut buf = vec![0u16; (bytes as usize / 2) + 1];
            if WinHttpQueryHeaders(
                self.request.0,
                WINHTTP_QUERY_CONTENT_LENGTH,
                null(),
                buf.as_mut_ptr() as *mut _,
                &mut bytes,
                null_mut(),
            ) == 0
            {
                return None;
            }
            from_wide_slice(&buf).trim().parse::<u64>().ok()
        }
    }

    pub fn location_header(&self) -> Option<String> {
        let mut bytes: u32 = 0;
        unsafe {
            WinHttpQueryHeaders(
                self.request.0,
                WINHTTP_QUERY_LOCATION,
                null(),
                null_mut(),
                &mut bytes,
                null_mut(),
            );
            if GetLastError() != ERROR_INSUFFICIENT_BUFFER || bytes == 0 || bytes > 16384 {
                return None;
            }
            let mut buf = vec![0u16; (bytes as usize / 2) + 1];
            if WinHttpQueryHeaders(
                self.request.0,
                WINHTTP_QUERY_LOCATION,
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

    /// Reads response chunks via a callback `on_chunk(&[u8]) -> Result<bool, E>` (return false to abort).
    pub fn read_chunks<E, F>(&self, mut on_chunk: F) -> Result<(), E>
    where
        F: FnMut(&[u8]) -> Result<bool, E>,
    {
        let mut buf = [0u8; 16384];
        loop {
            let mut avail: u32 = 0;
            if unsafe { WinHttpQueryDataAvailable(self.request.0, &mut avail) } == 0 || avail == 0 {
                break;
            }
            while avail > 0 {
                let to_read = (avail as usize).min(buf.len()) as u32;
                let mut got: u32 = 0;
                if unsafe {
                    WinHttpReadData(self.request.0, buf.as_mut_ptr() as *mut _, to_read, &mut got)
                } == 0
                    || got == 0
                {
                    break;
                }
                avail -= got;
                if !on_chunk(&buf[..got as usize])? {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    pub fn read_all(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let _ = self.read_chunks::<(), _>(|c| {
            out.extend_from_slice(c);
            Ok(true)
        });
        out
    }
}

/// Runs a hidden command (e.g. system `curl.exe` for SOCKS proxy) and captures stdout.
pub fn run_hidden_cmd_capture(
    cmd: &str,
    timeout_ms: u32,
    capture_stderr: bool,
) -> Option<(Vec<u8>, u32)> {
    unsafe {
        let mut sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: null_mut(),
            bInheritHandle: 1,
        };
        let (mut rd, mut wr): (HANDLE, HANDLE) = (null_mut(), null_mut());
        if CreatePipe(&mut rd, &mut wr, &mut sa, 0) == 0 {
            return None;
        }
        SetHandleInformation(rd, HANDLE_FLAG_INHERIT, 0);

        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        si.dwFlags = STARTF_USESHOWWINDOW | STARTF_USESTDHANDLES;
        si.wShowWindow = SW_HIDE as u16;
        si.hStdOutput = wr;
        si.hStdError = if capture_stderr { wr } else { null_mut() };

        let mut cmd_w = to_wide(cmd);
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        let ok = CreateProcessW(
            null(),
            cmd_w.as_mut_ptr(),
            null(),
            null(),
            1,
            CREATE_NO_WINDOW,
            null(),
            null(),
            &si,
            &mut pi,
        );
        CloseHandle(wr);
        if ok == 0 {
            CloseHandle(rd);
            return None;
        }

        let mut out = Vec::new();
        let mut chunk = [0u8; 4096];
        let mut got: u32 = 0;
        while ReadFile(
            rd,
            chunk.as_mut_ptr(),
            chunk.len() as u32,
            &mut got,
            null_mut(),
        ) != 0
            && got > 0
        {
            out.extend_from_slice(&chunk[..got as usize]);
        }

        WaitForSingleObject(pi.hProcess, timeout_ms);
        let mut exit_code: u32 = 1;
        GetExitCodeProcess(pi.hProcess, &mut exit_code);

        CloseHandle(rd);
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
        Some((out, exit_code))
    }
}
