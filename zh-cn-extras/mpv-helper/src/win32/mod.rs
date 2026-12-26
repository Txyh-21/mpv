//! Shared Win32 primitives: DPI awareness, Win11 rounded corners, owner-window centering,
//! UTF-16 helpers, stdout UTF-8 output, and safe process termination/launch.

pub mod net;
pub mod ui;

use std::ffi::OsStr;
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    CloseHandle, FreeLibrary, GetLastError, BOOL, HANDLE, HWND, LPARAM, RECT, TRUE,
};
use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE};
use windows_sys::Win32::Graphics::Gdi::{
    GetDC, GetDeviceCaps, GetMonitorInfoW, MonitorFromPoint, MonitorFromRect, MonitorFromWindow,
    ReleaseDC, LOGPIXELSY, MONITORINFO, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY,
};
use windows_sys::Win32::Storage::FileSystem::{
    MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, OpenProcess, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
    PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    STARTF_USESHOWWINDOW, STARTUPINFOW,
};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetCursorPos, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId,
    IsIconic, IsWindow, MessageBoxW, PostMessageW, SetProcessDPIAware, SW_SHOWNORMAL, WM_CLOSE,
};

pub fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

pub fn to_wide_os(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

pub fn from_wide_slice(ws: &[u16]) -> String {
    let end = ws.iter().position(|&c| c == 0).unwrap_or(ws.len());
    String::from_utf16_lossy(&ws[..end])
}

pub unsafe fn from_wide_ptr(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *ptr.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
}

pub fn write_stdout_utf8(s: &str) -> bool {
    let mut out = std::io::stdout().lock();
    out.write_all(s.as_bytes()).is_ok() && out.flush().is_ok()
}

pub fn enable_dpi_awareness() {
    unsafe {
        let user32 = GetModuleHandleW(to_wide("user32.dll").as_ptr());
        if !user32.is_null() {
            if let Some(p) = GetProcAddress(user32, b"SetProcessDpiAwarenessContext\0".as_ptr()) {
                let func: extern "system" fn(DPI_AWARENESS_CONTEXT) -> BOOL =
                    std::mem::transmute(p);
                if func(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) != 0 {
                    return;
                }
                if func(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE) != 0 {
                    return;
                }
            }
        }
        let shcore = LoadLibraryW(to_wide("shcore.dll").as_ptr());
        if !shcore.is_null() {
            let mut ok = false;
            if let Some(p) = GetProcAddress(shcore, b"SetProcessDpiAwareness\0".as_ptr()) {
                let func: extern "system" fn(i32) -> i32 = std::mem::transmute(p);
                // PROCESS_PER_MONITOR_DPI_AWARE = 2, E_ACCESSDENIED = 0x80070005 (already set)
                let hr = func(2);
                ok = hr >= 0 || hr == 0x8007_0005u32 as i32;
            }
            FreeLibrary(shcore);
            if ok {
                return;
            }
        }
        SetProcessDPIAware();
    }
}

pub fn query_window_dpi(hwnd: HWND) -> u32 {
    unsafe {
        if !hwnd.is_null() {
            let user32 = GetModuleHandleW(to_wide("user32.dll").as_ptr());
            if !user32.is_null() {
                if let Some(p) = GetProcAddress(user32, b"GetDpiForWindow\0".as_ptr()) {
                    let func: extern "system" fn(HWND) -> u32 = std::mem::transmute(p);
                    let dpi = func(hwnd);
                    if dpi > 0 {
                        return dpi;
                    }
                }
            }
        }
        let shcore = LoadLibraryW(to_wide("shcore.dll").as_ptr());
        if !shcore.is_null() {
            let mut found = 0u32;
            if let Some(p) = GetProcAddress(shcore, b"GetDpiForMonitor\0".as_ptr()) {
                let func: extern "system" fn(
                    *mut core::ffi::c_void,
                    i32,
                    *mut u32,
                    *mut u32,
                ) -> i32 = std::mem::transmute(p);
                let mon = if !hwnd.is_null() {
                    MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)
                } else {
                    let mut pt = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
                    GetCursorPos(&mut pt);
                    MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST)
                };
                if !mon.is_null() {
                    let (mut dx, mut dy) = (0u32, 0u32);
                    if func(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) == 0 && dx > 0 {
                        found = dx;
                    }
                }
            }
            FreeLibrary(shcore);
            if found > 0 {
                return found;
            }
        }
        let hdc = GetDC(null_mut());
        if !hdc.is_null() {
            let dpi = GetDeviceCaps(hdc, LOGPIXELSY as i32);
            ReleaseDC(null_mut(), hdc);
            if dpi > 0 {
                return dpi as u32;
            }
        }
        96
    }
}

#[inline]
pub fn dpi_scale(px: i32, dpi: u32) -> i32 {
    let prod = px as i64 * dpi as i64;
    let half = if prod >= 0 { 48 } else { -48 };
    ((prod + half) / 96) as i32
}

pub fn enable_rounded_corners(hwnd: HWND) {
    unsafe {
        // DWMWCP_ROUND = 2 (Windows 11; ignored gracefully on Windows 10)
        let pref: i32 = 2;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            &pref as *const i32 as *const _,
            std::mem::size_of::<i32>() as u32,
        );
    }
}

pub fn parse_owner_hwnd(s: &str) -> HWND {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return null_mut();
    }
    let val = if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        usize::from_str_radix(hex, 16).ok()
    } else {
        trimmed.parse::<usize>().ok()
    };
    let Some(v) = val else {
        return null_mut();
    };
    if v == 0 {
        return null_mut();
    }
    let hwnd = v as HWND;
    unsafe {
        if IsWindow(hwnd) != 0 {
            hwnd
        } else {
            null_mut()
        }
    }
}

pub fn calc_centered_pos(owner_hwnd: HWND, win_w: i32, win_h: i32) -> Option<(i32, i32)> {
    unsafe {
        let valid_owner =
            !owner_hwnd.is_null() && IsWindow(owner_hwnd) != 0 && IsIconic(owner_hwnd) == 0;
        let mut pt = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
        let mon = if valid_owner {
            MonitorFromWindow(owner_hwnd, MONITOR_DEFAULTTONEAREST)
        } else {
            let fg = GetForegroundWindow();
            let mut m = null_mut();
            if !fg.is_null() && IsIconic(fg) == 0 {
                let mut rc: RECT = std::mem::zeroed();
                if GetWindowRect(fg, &mut rc) != 0 {
                    m = MonitorFromRect(&rc, MONITOR_DEFAULTTONEAREST);
                }
            }
            if m.is_null() && GetCursorPos(&mut pt) != 0 {
                m = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            }
            if m.is_null() {
                m = MonitorFromPoint(
                    windows_sys::Win32::Foundation::POINT { x: 0, y: 0 },
                    MONITOR_DEFAULTTOPRIMARY,
                );
            }
            m
        };

        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(mon, &mut mi) == 0 {
            return None;
        }
        let work = mi.rcWork;
        let (mut x, mut y) = if valid_owner {
            let mut orc: RECT = std::mem::zeroed();
            if GetWindowRect(owner_hwnd, &mut orc) != 0 {
                (
                    orc.left + ((orc.right - orc.left) - win_w) / 2,
                    orc.top + ((orc.bottom - orc.top) - win_h) / 2,
                )
            } else {
                (
                    work.left + ((work.right - work.left) - win_w) / 2,
                    work.top + ((work.bottom - work.top) - win_h) / 2,
                )
            }
        } else {
            (
                work.left + ((work.right - work.left) - win_w) / 2,
                work.top + ((work.bottom - work.top) - win_h) / 2,
            )
        };

        if x + win_w > work.right {
            x = work.right - win_w;
        }
        if y + win_h > work.bottom {
            y = work.bottom - win_h;
        }
        if x < work.left {
            x = work.left;
        }
        if y < work.top {
            y = work.top;
        }
        Some((x, y))
    }
}

pub fn msg_box(hwnd: HWND, text: &str, title: &str, flags: u32) -> i32 {
    let t = to_wide(text);
    let cap = to_wide(title);
    unsafe { MessageBoxW(hwnd, t.as_ptr(), cap.as_ptr(), flags) }
}

pub fn replace_file_atomic(src: &Path, dst: &Path) -> Result<(), u32> {
    let s = to_wide_os(src.as_os_str());
    let d = to_wide_os(dst.as_os_str());
    unsafe {
        if MoveFileExW(
            s.as_ptr(),
            d.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        ) != 0
        {
            Ok(())
        } else {
            Err(GetLastError())
        }
    }
}

/// Gracefully closes a target `mpv.exe` / `mpv.com` process by posting WM_CLOSE to its windows,
/// waiting up to `timeout_ms`, and forcefully terminating it if it is still alive.
pub fn close_and_wait_process(pid: u32, timeout_ms: u32) {
    if pid == 0 {
        return;
    }
    unsafe extern "system" fn enum_close_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let target_pid = lparam as u32;
        let mut win_pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut win_pid);
        if win_pid == target_pid {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
        }
        TRUE
    }

    unsafe {
        let hproc: HANDLE = OpenProcess(
            PROCESS_SYNCHRONIZE | PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        );
        if hproc.is_null() {
            return;
        }
        // Guard against PID reuse: only close/terminate if the image is actually mpv.exe / mpv.com.
        let mut img_buf = [0u16; 1024];
        let mut img_len = img_buf.len() as u32;
        let is_mpv = if QueryFullProcessImageNameW(hproc, 0, img_buf.as_mut_ptr(), &mut img_len) != 0
        {
            let img = from_wide_slice(&img_buf[..img_len as usize]).to_ascii_lowercase();
            img.ends_with("\\mpv.exe")
                || img.ends_with("\\mpv.com")
                || img == "mpv.exe"
                || img == "mpv.com"
        } else {
            false
        };
        if !is_mpv {
            CloseHandle(hproc);
            return;
        }

        EnumWindows(Some(enum_close_proc), pid as LPARAM);
        let wait_res = WaitForSingleObject(hproc, timeout_ms);
        if wait_res != 0 {
            // WAIT_OBJECT_0 == 0; still running -> terminate
            TerminateProcess(hproc, 0);
            WaitForSingleObject(hproc, 2000);
        }
        CloseHandle(hproc);
    }
}

/// Launches an executable detached (e.g. restarting mpv.exe after update).
pub fn launch_detached(exe_path: &Path) -> bool {
    let mut cmd = to_wide(&format!("\"{}\"", exe_path.display()));
    unsafe {
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        si.dwFlags = STARTF_USESHOWWINDOW;
        si.wShowWindow = SW_SHOWNORMAL as u16;
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        let ok = CreateProcessW(
            null(),
            cmd.as_mut_ptr(),
            null(),
            null(),
            0,
            0,
            null(),
            null(),
            &si,
            &mut pi,
        );
        if ok != 0 {
            CloseHandle(pi.hThread);
            CloseHandle(pi.hProcess);
            true
        } else {
            false
        }
    }
}
