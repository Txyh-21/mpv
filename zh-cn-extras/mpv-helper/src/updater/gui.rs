//! Native Win32 Fluent updater window with instant check, proxy toggle, and built-in
//! live resumable download + SHA-256 verification + ZIP extraction + mpv restart (zero PowerShell).

use std::cell::{Cell, RefCell};
use std::fs;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, InvalidateRect, SetBkColor, SetTextColor, UpdateWindow, PAINTSTRUCT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemServices::{SS_ENDELLIPSIS, SS_LEFT, SS_NOPREFIX};
use windows_sys::Win32::UI::Controls::{DRAWITEMSTRUCT, ODT_BUTTON};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetFocus, IsWindowEnabled, SetFocus, VK_ESCAPE, VK_RETURN,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetMessageW, GetWindowLongPtrW, GetWindowLongW, IsDialogMessageW, LoadCursorW, LoadIconW,
    MoveWindow, PostMessageW, PostQuitMessage, RegisterClassExW, SendMessageW, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage,
    UnregisterClassW, BN_CLICKED, BS_DEFPUSHBUTTON, BS_OWNERDRAW, CS_HREDRAW, CS_VREDRAW,
    CW_USEDEFAULT, GWLP_USERDATA, GWL_EXSTYLE, GWL_STYLE, IDCANCEL, IDC_ARROW, IDI_APPLICATION,
    IDOK, IDYES, MB_ICONINFORMATION, MB_ICONQUESTION, MB_ICONWARNING, MB_OK, MB_YESNO, MSG,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SW_HIDE, SW_SHOW, WM_APP, WM_CLOSE, WM_COMMAND,
    WM_CREATE, WM_CTLCOLORSTATIC, WM_DESTROY, WM_DPICHANGED, WM_DRAWITEM, WM_KEYDOWN, WM_NCDESTROY,
    WM_PAINT, WM_SETFONT, WNDCLASSEXW, WS_CAPTION, WS_CHILD, WS_EX_TOOLWINDOW, WS_OVERLAPPED,
    WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};

use crate::win32::ui::{
    attach_hover_subclass, draw_rounded_button, draw_rounded_progress_bar, draw_win11_checkbox,
    CtrlState, OwnedGdi, CLR_BG, CLR_TEXT, CLR_TEXT_MUTED,
};
use crate::win32::{
    calc_centered_pos, close_and_wait_process, dpi_scale, enable_dpi_awareness,
    enable_rounded_corners, launch_detached, msg_box, query_window_dpi, to_wide,
};

use super::core::{
    check_install_dir_writable, extract_and_install_zip, read_config, read_local_version,
    sanitize_tag_for_dir, save_config, write_last_check_timestamp, UpdaterConfig,
};
use super::net::{
    check_latest_tag, download_file_resumable, fetch_expected_sha256, fetch_release_notes,
    resolve_release_assets, verify_zip_sha256_against, CheckStatus,
};

const IDC_LBL_VER: i32 = 1001;
const IDC_CHK_PROXY: i32 = 1002;
const IDC_BTN_CHECK: i32 = IDOK;
const IDC_BTN_CLOSE: i32 = IDCANCEL;
const IDC_LBL_STATUS: i32 = 1003;

const WM_APP_CHECK_DONE: u32 = WM_APP + 1;
const WM_APP_PROGRESS: u32 = WM_APP + 2;
const WM_APP_INSTALL_DONE: u32 = WM_APP + 3;
const WM_APP_ENTER_CRITICAL: u32 = WM_APP + 4;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Idle,
    Checking,
    Installing,
}

struct CheckOutcome {
    status: CheckStatus,
    release_notes: Option<String>,
}

struct ProgressUpdate {
    percent: u32,
    text: String,
}

struct InstallOutcome {
    ok: bool,
    cancelled: bool,
    message: String,
}

struct Fonts {
    ui: OwnedGdi,
    ver: OwnedGdi,
}

/// Window state accessed strictly via `&UpdaterApp` + interior mutability so synchronous
/// re-entrant Win32 callbacks (`MessageBoxW`, `SetWindowPos`, `DestroyWindow`, etc.)
/// can NEVER create overlapping `&mut` references.
struct UpdaterApp {
    install_dir: PathBuf,
    repo: String,
    mpv_pid: u32,
    owner_hwnd: HWND,
    cfg: RefCell<UpdaterConfig>,

    hwnd: Cell<HWND>,
    lbl_ver: Cell<HWND>,
    chk_proxy: Cell<HWND>,
    lbl_status: Cell<HWND>,
    btn_check: Cell<HWND>,
    btn_close: Cell<HWND>,

    chk_state: CtrlState,
    btn_check_state: CtrlState,
    btn_close_state: CtrlState,

    bg_brush: OwnedGdi,
    fonts: RefCell<Fonts>,
    dpi: Cell<u32>,

    mode: Cell<Mode>,
    non_cancellable: Cell<bool>,
    progress_pct: Cell<u32>,
    progress_rc: Cell<RECT>,
    cancel_flag: RefCell<Option<Arc<AtomicBool>>>,
}

impl UpdaterApp {
    fn scale(&self, px: i32) -> i32 {
        dpi_scale(px, self.dpi.get())
    }

    fn font_ui(&self) -> windows_sys::Win32::Graphics::Gdi::HFONT {
        self.fonts.borrow().ui.as_font()
    }

    fn font_ver(&self) -> windows_sys::Win32::Graphics::Gdi::HFONT {
        self.fonts.borrow().ver.as_font()
    }

    /// Creates new fonts for the current DPI, swaps them in, and returns the previous fonts so
    /// the caller can keep them alive until `layout()` finishes sending `WM_SETFONT`.
    fn replace_fonts(&self) -> Fonts {
        let dpi = self.dpi.get();
        let next = Fonts {
            ui: OwnedGdi::font(13, dpi),
            ver: OwnedGdi::font(14, dpi),
        };
        std::mem::replace(&mut *self.fonts.borrow_mut(), next)
    }

    fn is_cancelling(&self) -> bool {
        self.cancel_flag
            .borrow()
            .as_ref()
            .is_some_and(|f| f.load(Ordering::Acquire))
    }

    unsafe fn layout(&self, center_on_monitor: bool) {
        let hwnd = self.hwnd.get();
        let installing = self.mode.get() == Mode::Installing;
        let cw = self.scale(if installing { 380 } else { 340 });
        let ch = self.scale(if installing { 166 } else { 142 });

        let mut wr = RECT {
            left: 0,
            top: 0,
            right: cw,
            bottom: ch,
        };
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let exstyle = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        AdjustWindowRectEx(&mut wr, style, 0, exstyle);
        let ww = wr.right - wr.left;
        let wh = wr.bottom - wr.top;

        if center_on_monitor {
            if let Some((x, y)) = calc_centered_pos(self.owner_hwnd, ww, wh) {
                SetWindowPos(hwnd, null_mut(), x, y, ww, wh, SWP_NOZORDER | SWP_NOACTIVATE);
            } else {
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    0,
                    0,
                    ww,
                    wh,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        } else {
            SetWindowPos(
                hwnd,
                null_mut(),
                0,
                0,
                ww,
                wh,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }

        let pad_x = self.scale(22);
        let inner_w = cw - pad_x * 2;
        let btn_h = self.scale(32);
        let btn_close_w = self.scale(78);
        let btn_check_w = self.scale(94);
        let btn_gap = self.scale(10);

        let f_ui = self.font_ui();
        let f_ver = self.font_ver();

        let lbl_ver = self.lbl_ver.get();
        let chk_proxy = self.chk_proxy.get();
        let lbl_status = self.lbl_status.get();
        let btn_check = self.btn_check.get();
        let btn_close = self.btn_close.get();

        if !lbl_ver.is_null() {
            SendMessageW(lbl_ver, WM_SETFONT, f_ver as WPARAM, 1);
            MoveWindow(lbl_ver, pad_x, self.scale(20), inner_w, self.scale(24), 1);
        }

        if installing {
            if !chk_proxy.is_null() {
                ShowWindow(chk_proxy, SW_HIDE);
            }
            if !btn_check.is_null() {
                ShowWindow(btn_check, SW_HIDE);
            }
            if !lbl_status.is_null() {
                SendMessageW(lbl_status, WM_SETFONT, f_ui as WPARAM, 1);
                MoveWindow(lbl_status, pad_x, self.scale(52), inner_w, self.scale(22), 1);
                ShowWindow(lbl_status, SW_SHOW);
            }
            self.progress_rc.set(RECT {
                left: pad_x,
                top: self.scale(84),
                right: pad_x + inner_w,
                bottom: self.scale(94),
            });
            if !btn_close.is_null() {
                SendMessageW(btn_close, WM_SETFONT, f_ui as WPARAM, 1);
                SetWindowTextW(btn_close, to_wide("取消").as_ptr());
                MoveWindow(
                    btn_close,
                    pad_x + inner_w - btn_close_w,
                    self.scale(116),
                    btn_close_w,
                    btn_h,
                    1,
                );
            }
        } else {
            self.progress_rc.set(RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            });
            if !lbl_status.is_null() {
                ShowWindow(lbl_status, SW_HIDE);
            }
            if !chk_proxy.is_null() {
                SendMessageW(chk_proxy, WM_SETFONT, f_ui as WPARAM, 1);
                MoveWindow(
                    chk_proxy,
                    pad_x,
                    self.scale(52),
                    self.scale(160),
                    self.scale(24),
                    1,
                );
                ShowWindow(chk_proxy, SW_SHOW);
            }
            let btn_y = self.scale(90);
            if !btn_check.is_null() {
                SendMessageW(btn_check, WM_SETFONT, f_ui as WPARAM, 1);
                MoveWindow(
                    btn_check,
                    pad_x + inner_w - btn_close_w - btn_gap - btn_check_w,
                    btn_y,
                    btn_check_w,
                    btn_h,
                    1,
                );
                ShowWindow(btn_check, SW_SHOW);
            }
            if !btn_close.is_null() {
                SendMessageW(btn_close, WM_SETFONT, f_ui as WPARAM, 1);
                SetWindowTextW(btn_close, to_wide("关闭").as_ptr());
                MoveWindow(
                    btn_close,
                    pad_x + inner_w - btn_close_w,
                    btn_y,
                    btn_close_w,
                    btn_h,
                    1,
                );
            }
        }
        InvalidateRect(hwnd, null(), 1);
    }

    unsafe fn set_checking_ui(&self, checking: bool) {
        self.mode.set(if checking { Mode::Checking } else { Mode::Idle });
        let btn_check = self.btn_check.get();
        let chk_proxy = self.chk_proxy.get();
        EnableWindow(btn_check, (!checking) as i32);
        EnableWindow(chk_proxy, (!checking) as i32);
        SetWindowTextW(
            btn_check,
            to_wide(if checking { "检查中..." } else { "检查更新" }).as_ptr(),
        );
        InvalidateRect(btn_check, null(), 0);
        InvalidateRect(chk_proxy, null(), 0);
    }

    unsafe fn start_check(&self) {
        if self.mode.get() != Mode::Idle {
            return;
        }
        let (use_proxy, proxy_url) = {
            let cfg = self.cfg.borrow();
            let _ = save_config(&self.install_dir, &cfg);
            (cfg.use_proxy, cfg.proxy_url.clone())
        };
        self.set_checking_ui(true);

        let cancel = Arc::new(AtomicBool::new(false));
        *self.cancel_flag.borrow_mut() = Some(cancel.clone());

        let hwnd_raw = self.hwnd.get() as usize;
        let repo = self.repo.clone();
        let local_ver = read_local_version(&self.install_dir);

        thread::spawn(move || {
            let status = check_latest_tag(&repo, use_proxy, &proxy_url);
            let release_notes = match &status {
                CheckStatus::Ok { latest_tag }
                    if latest_tag != &local_ver && !cancel.load(Ordering::Acquire) =>
                {
                    fetch_release_notes(&repo, latest_tag, use_proxy, &proxy_url)
                }
                _ => None,
            };
            if !cancel.load(Ordering::Acquire) {
                let boxed = Box::into_raw(Box::new(CheckOutcome {
                    status,
                    release_notes,
                }));
                if PostMessageW(hwnd_raw as HWND, WM_APP_CHECK_DONE, 0, boxed as LPARAM) == 0 {
                    let _ = Box::from_raw(boxed);
                }
            }
        });
    }

    unsafe fn start_install(&self, latest_tag: String) {
        self.mode.set(Mode::Installing);
        self.non_cancellable.set(false);
        self.progress_pct.set(0);
        let title = format!("正在升级至 {latest_tag}");
        SetWindowTextW(self.lbl_ver.get(), to_wide(&title).as_ptr());
        SetWindowTextW(self.lbl_status.get(), to_wide("正在获取更新包信息...").as_ptr());
        EnableWindow(self.btn_close.get(), 1);
        self.layout(true);
        SetFocus(self.btn_close.get());

        let cancel = Arc::new(AtomicBool::new(false));
        *self.cancel_flag.borrow_mut() = Some(cancel.clone());

        let (use_proxy, proxy_url) = {
            let cfg = self.cfg.borrow();
            (cfg.use_proxy, cfg.proxy_url.clone())
        };

        let hwnd_raw = self.hwnd.get() as usize;
        let install_dir = self.install_dir.clone();
        let repo = self.repo.clone();
        let mpv_pid = self.mpv_pid;

        thread::spawn(move || {
            let post_progress = |pct: u32, text: String| {
                if cancel.load(Ordering::Acquire) {
                    return;
                }
                let boxed = Box::into_raw(Box::new(ProgressUpdate { percent: pct, text }));
                if PostMessageW(hwnd_raw as HWND, WM_APP_PROGRESS, 0, boxed as LPARAM) == 0 {
                    let _ = Box::from_raw(boxed);
                }
            };
            let enter_critical = || {
                PostMessageW(hwnd_raw as HWND, WM_APP_ENTER_CRITICAL, 0, 0);
            };

            let outcome = run_native_install_pipeline(
                &install_dir,
                &repo,
                &latest_tag,
                mpv_pid,
                use_proxy,
                &proxy_url,
                &cancel,
                &post_progress,
                &enter_critical,
            );
            let boxed = Box::into_raw(Box::new(outcome));
            if PostMessageW(hwnd_raw as HWND, WM_APP_INSTALL_DONE, 0, boxed as LPARAM) == 0 {
                let _ = Box::from_raw(boxed);
            }
        });
    }

    unsafe fn request_cancel(&self) {
        if self.non_cancellable.get() {
            return;
        }
        let flag = self.cancel_flag.borrow().clone();
        if let Some(flag) = flag {
            flag.store(true, Ordering::Release);
            EnableWindow(self.btn_close.get(), 0);
            SetWindowTextW(
                self.lbl_status.get(),
                to_wide("正在取消，已保留下载进度...").as_ptr(),
            );
        }
    }

    unsafe fn handle_check_done(&self, outcome: CheckOutcome) {
        *self.cancel_flag.borrow_mut() = None;
        self.set_checking_ui(false);

        let hwnd = self.hwnd.get();
        match outcome.status {
            CheckStatus::Ok { latest_tag } => {
                write_last_check_timestamp(&self.install_dir);
                let local_ver = read_local_version(&self.install_dir);
                SetWindowTextW(
                    self.lbl_ver.get(),
                    to_wide(&format!("当前版本：{local_ver}")).as_ptr(),
                );

                if local_ver == latest_tag {
                    msg_box(
                        hwnd,
                        &format!("当前已是最新版本 ({local_ver})，无需更新。"),
                        "检查更新",
                        MB_OK | MB_ICONINFORMATION,
                    );
                } else {
                    let prompt = match outcome.release_notes {
                        Some(notes) => format!(
                            "检测到新版本：{latest_tag}\n当前版本：{local_ver}\n\n更新内容：\n{notes}\n\n是否立即下载并更新？（将保留你的个人配置，支持断点续传）"
                        ),
                        None => format!(
                            "检测到新版本：{latest_tag}\n当前版本：{local_ver}\n\n是否立即下载并更新？（将保留你的个人配置，支持断点续传）"
                        ),
                    };
                    if msg_box(hwnd, &prompt, "发现新版本", MB_YESNO | MB_ICONQUESTION) == IDYES {
                        self.start_install(latest_tag);
                    }
                }
            }
            CheckStatus::RateLimit { message, .. } | CheckStatus::Error { message } => {
                msg_box(
                    hwnd,
                    &format!("检查更新失败：\n{message}"),
                    "检查更新失败",
                    MB_OK | MB_ICONWARNING,
                );
            }
        }
    }

    unsafe fn handle_install_done(&self, out: InstallOutcome) {
        *self.cancel_flag.borrow_mut() = None;
        self.non_cancellable.set(false);
        let hwnd = self.hwnd.get();
        if out.ok {
            DestroyWindow(hwnd);
            return;
        }
        if !out.cancelled {
            msg_box(
                hwnd,
                &format!("更新失败：\n{}", out.message),
                "更新失败",
                MB_OK | MB_ICONWARNING,
            );
        }
        // Restore idle state so user can retry or toggle proxy
        self.mode.set(Mode::Idle);
        let local_ver = read_local_version(&self.install_dir);
        SetWindowTextW(
            self.lbl_ver.get(),
            to_wide(&format!("当前版本：{local_ver}")).as_ptr(),
        );
        EnableWindow(self.btn_close.get(), 1);
        self.layout(true);
        SetFocus(self.btn_check.get());
    }
}

#[allow(clippy::too_many_arguments)]
fn run_native_install_pipeline(
    install_dir: &PathBuf,
    repo: &str,
    latest_tag: &str,
    mpv_pid: u32,
    use_proxy: bool,
    proxy_url: &str,
    cancel: &AtomicBool,
    post_progress: &dyn Fn(u32, String),
    enter_critical: &dyn Fn(),
) -> InstallOutcome {
    let assets = match resolve_release_assets(repo, latest_tag, use_proxy, proxy_url) {
        Ok(a) => a,
        Err(e) => {
            return InstallOutcome {
                ok: false,
                cancelled: cancel.load(Ordering::Acquire),
                message: e,
            };
        }
    };

    if cancel.load(Ordering::Acquire) {
        return InstallOutcome {
            ok: false,
            cancelled: true,
            message: String::new(),
        };
    }

    let cache_root = std::env::temp_dir().join("mpv-update-cache");
    let safe_tag = sanitize_tag_for_dir(&assets.tag_name);
    let temp_root = cache_root.join(&safe_tag);
    if let Err(e) = fs::create_dir_all(&temp_root) {
        return InstallOutcome {
            ok: false,
            cancelled: false,
            message: format!("无法创建更新缓存目录：{e}"),
        };
    }

    // Clean older cached versions, keeping only current target for resume
    if let Ok(entries) = fs::read_dir(&cache_root) {
        for ent in entries.flatten() {
            if ent.file_name().to_string_lossy() != safe_tag && ent.path().is_dir() {
                let _ = fs::remove_dir_all(ent.path());
            }
        }
    }

    let zip_path = temp_root.join(&assets.zip_name);

    let make_dl_reporter = || {
        let mut last_pct = u32::MAX;
        let mut last_mb_tenths = u64::MAX;
        move |done: u64, total: u64| {
            let mb_tenths = done * 10 / (1024 * 1024);
            let pct = if total > 0 {
                ((done.min(total) * 75) / total) as u32
            } else {
                10
            };
            if pct != last_pct || mb_tenths != last_mb_tenths {
                last_pct = pct;
                last_mb_tenths = mb_tenths;
                let done_mb = done as f64 / (1024.0 * 1024.0);
                let msg = if total > 0 {
                    let total_mb = total as f64 / (1024.0 * 1024.0);
                    let real_pct = (done.min(total) * 100) / total;
                    format!("正在下载更新包... {done_mb:.1} MB / {total_mb:.1} MB ({real_pct}%)")
                } else {
                    format!("正在下载更新包... {done_mb:.1} MB")
                };
                post_progress(pct, msg);
            }
        }
    };

    if let Err(e) = download_file_resumable(
        &assets.zip_url,
        &zip_path,
        assets.zip_size,
        true,
        use_proxy,
        proxy_url,
        cancel,
        make_dl_reporter(),
    ) {
        return InstallOutcome {
            ok: false,
            cancelled: cancel.load(Ordering::Acquire),
            message: e,
        };
    }

    if cancel.load(Ordering::Acquire) {
        return InstallOutcome {
            ok: false,
            cancelled: true,
            message: String::new(),
        };
    }

    // Fetch SHA-256 ONCE so the second check after re-download cannot be silently bypassed
    post_progress(78, "正在校验 SHA-256 完整性...".into());
    let expected_sha = fetch_expected_sha256(
        assets.sha_url.as_deref(),
        &assets.zip_name,
        use_proxy,
        proxy_url,
    );
    if cancel.load(Ordering::Acquire) {
        return InstallOutcome {
            ok: false,
            cancelled: true,
            message: String::new(),
        };
    }

    match verify_zip_sha256_against(expected_sha.as_deref(), &zip_path) {
        Ok((true, _)) => {}
        Ok((false, _)) => {
            post_progress(5, "缓存文件校验不一致，正在重新下载...".into());
            if let Err(e) = download_file_resumable(
                &assets.zip_url,
                &zip_path,
                assets.zip_size,
                false,
                use_proxy,
                proxy_url,
                cancel,
                make_dl_reporter(),
            ) {
                return InstallOutcome {
                    ok: false,
                    cancelled: cancel.load(Ordering::Acquire),
                    message: e,
                };
            }
            if cancel.load(Ordering::Acquire) {
                return InstallOutcome {
                    ok: false,
                    cancelled: true,
                    message: String::new(),
                };
            }
            post_progress(78, "正在重新校验 SHA-256...".into());
            match verify_zip_sha256_against(expected_sha.as_deref(), &zip_path) {
                Ok((true, _)) => {}
                Ok((false, detail)) => {
                    let _ = fs::remove_file(&zip_path);
                    return InstallOutcome {
                        ok: false,
                        cancelled: false,
                        message: format!("SHA-256 校验失败（{detail}），已中止更新以保护现有文件。"),
                    };
                }
                Err(e) => {
                    return InstallOutcome {
                        ok: false,
                        cancelled: false,
                        message: e,
                    };
                }
            }
        }
        Err(e) => {
            return InstallOutcome {
                ok: false,
                cancelled: false,
                message: e,
            };
        }
    }

    // Final cancel check + writability precheck BEFORE terminating mpv.exe
    if cancel.load(Ordering::Acquire) {
        return InstallOutcome {
            ok: false,
            cancelled: true,
            message: String::new(),
        };
    }
    if let Err(e) = check_install_dir_writable(install_dir) {
        return InstallOutcome {
            ok: false,
            cancelled: false,
            message: e,
        };
    }

    // Non-cancellable install phase begins
    enter_critical();

    if mpv_pid > 0 {
        post_progress(84, "正在关闭 mpv 以释放程序文件...".into());
        close_and_wait_process(mpv_pid, 8000);
    }

    post_progress(90, "正在解压并替换程序文件（保留个人配置）...".into());
    if let Err(e) = extract_and_install_zip(&zip_path, install_dir) {
        return InstallOutcome {
            ok: false,
            cancelled: false,
            message: e,
        };
    }

    post_progress(98, "正在清理临时缓存...".into());
    let _ = fs::remove_dir_all(&temp_root);

    post_progress(100, format!("更新完成！已升级至 {}，正在重启 mpv...", assets.tag_name));
    let mpv_exe = install_dir.join("mpv.exe");
    if mpv_exe.exists() {
        launch_detached(&mpv_exe);
    }
    thread::sleep(std::time::Duration::from_millis(600));

    InstallOutcome {
        ok: true,
        cancelled: false,
        message: String::new(),
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_CREATE {
        let cs = lp as *const windows_sys::Win32::UI::WindowsAndMessaging::CREATESTRUCTW;
        let app_ptr = (*cs).lpCreateParams as *const UpdaterApp;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, app_ptr as isize);
        let app = &*app_ptr;
        app.hwnd.set(hwnd);
        app.dpi.set(query_window_dpi(hwnd));
        let _old_fonts = app.replace_fonts();
        enable_rounded_corners(hwnd);

        let local_ver = read_local_version(&app.install_dir);
        let static_cls = to_wide("STATIC");
        let btn_cls = to_wide("BUTTON");

        let lbl_ver = CreateWindowExW(
            0,
            static_cls.as_ptr(),
            to_wide(&format!("当前版本：{local_ver}")).as_ptr(),
            WS_CHILD | WS_VISIBLE | SS_LEFT | SS_ENDELLIPSIS | SS_NOPREFIX,
            0,
            0,
            100,
            20,
            hwnd,
            IDC_LBL_VER as isize as _,
            null_mut(),
            null(),
        );
        app.lbl_ver.set(lbl_ver);

        let lbl_status = CreateWindowExW(
            0,
            static_cls.as_ptr(),
            to_wide("").as_ptr(),
            WS_CHILD | SS_LEFT | SS_ENDELLIPSIS | SS_NOPREFIX,
            0,
            0,
            100,
            20,
            hwnd,
            IDC_LBL_STATUS as isize as _,
            null_mut(),
            null(),
        );
        app.lbl_status.set(lbl_status);

        let chk_proxy = CreateWindowExW(
            0,
            btn_cls.as_ptr(),
            to_wide("启用更新代理").as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW as u32,
            0,
            0,
            100,
            20,
            hwnd,
            IDC_CHK_PROXY as isize as _,
            null_mut(),
            null(),
        );
        app.chk_proxy.set(chk_proxy);

        let btn_check = CreateWindowExW(
            0,
            btn_cls.as_ptr(),
            to_wide("检查更新").as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW as u32 | BS_DEFPUSHBUTTON as u32,
            0,
            0,
            94,
            32,
            hwnd,
            IDC_BTN_CHECK as isize as _,
            null_mut(),
            null(),
        );
        app.btn_check.set(btn_check);

        let btn_close = CreateWindowExW(
            0,
            btn_cls.as_ptr(),
            to_wide("关闭").as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW as u32,
            0,
            0,
            78,
            32,
            hwnd,
            IDC_BTN_CLOSE as isize as _,
            null_mut(),
            null(),
        );
        app.btn_close.set(btn_close);

        attach_hover_subclass(chk_proxy, 1, &app.chk_state as *const CtrlState);
        attach_hover_subclass(btn_check, 2, &app.btn_check_state as *const CtrlState);
        attach_hover_subclass(btn_close, 3, &app.btn_close_state as *const CtrlState);

        app.layout(true);
        SetFocus(btn_check);
        return 0;
    }

    let app_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const UpdaterApp;
    if app_ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let app = &*app_ptr;

    match msg {
        WM_CTLCOLORSTATIC => {
            let hdc = wp as windows_sys::Win32::Graphics::Gdi::HDC;
            let ctl = lp as HWND;
            SetBkColor(hdc, CLR_BG);
            SetTextColor(
                hdc,
                if ctl == app.lbl_status.get() {
                    CLR_TEXT_MUTED
                } else {
                    CLR_TEXT
                },
            );
            return app.bg_brush.as_brush() as LRESULT;
        }
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let prc = app.progress_rc.get();
            if app.mode.get() == Mode::Installing && prc.right > prc.left {
                draw_rounded_progress_bar(hdc, prc, app.progress_pct.get(), app.bg_brush.as_brush());
            }
            EndPaint(hwnd, &ps);
            return 0;
        }
        WM_DRAWITEM => {
            let dis = &*(lp as *const DRAWITEMSTRUCT);
            if dis.CtlType == ODT_BUTTON {
                let f_ui = app.font_ui();
                let dpi = app.dpi.get();
                match dis.CtlID as i32 {
                    IDC_BTN_CHECK => {
                        draw_rounded_button(
                            dis,
                            true,
                            Some(&app.btn_check_state),
                            app.bg_brush.as_brush(),
                            f_ui,
                            dpi,
                        );
                        return 1;
                    }
                    IDC_BTN_CLOSE => {
                        draw_rounded_button(
                            dis,
                            false,
                            Some(&app.btn_close_state),
                            app.bg_brush.as_brush(),
                            f_ui,
                            dpi,
                        );
                        return 1;
                    }
                    IDC_CHK_PROXY => {
                        let checked = app.cfg.borrow().use_proxy;
                        draw_win11_checkbox(
                            dis,
                            checked,
                            &app.chk_state,
                            app.bg_brush.as_brush(),
                            f_ui,
                            dpi,
                        );
                        return 1;
                    }
                    _ => {}
                }
            }
        }
        WM_COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            let code = ((wp >> 16) & 0xFFFF) as u32;
            if id == IDC_CHK_PROXY && code == BN_CLICKED && app.mode.get() == Mode::Idle {
                {
                    let mut cfg = app.cfg.borrow_mut();
                    cfg.use_proxy = !cfg.use_proxy;
                    let _ = save_config(&app.install_dir, &cfg);
                }
                InvalidateRect(app.chk_proxy.get(), null(), 0);
                return 0;
            }
            if id == IDC_BTN_CHECK && code == BN_CLICKED {
                app.start_check();
                return 0;
            }
            if id == IDC_BTN_CLOSE && code == BN_CLICKED {
                if app.mode.get() == Mode::Installing {
                    app.request_cancel();
                } else {
                    DestroyWindow(hwnd);
                }
                return 0;
            }
        }
        WM_APP_CHECK_DONE => {
            if lp == 0 {
                return 0;
            }
            let outcome = *Box::from_raw(lp as *mut CheckOutcome);
            app.handle_check_done(outcome);
            return 0;
        }
        WM_APP_PROGRESS => {
            if lp == 0 {
                return 0;
            }
            let upd = *Box::from_raw(lp as *mut ProgressUpdate);
            if app.is_cancelling() && !app.non_cancellable.get() {
                return 0;
            }
            app.progress_pct.set(upd.percent);
            SetWindowTextW(app.lbl_status.get(), to_wide(&upd.text).as_ptr());
            let prc = app.progress_rc.get();
            InvalidateRect(hwnd, &prc, 0);
            return 0;
        }
        WM_APP_ENTER_CRITICAL => {
            app.non_cancellable.set(true);
            EnableWindow(app.btn_close.get(), 0);
            InvalidateRect(app.btn_close.get(), null(), 0);
            return 0;
        }
        WM_APP_INSTALL_DONE => {
            if lp == 0 {
                return 0;
            }
            let out = *Box::from_raw(lp as *mut InstallOutcome);
            app.handle_install_done(out);
            return 0;
        }
        WM_DPICHANGED => {
            app.dpi.set(((wp >> 16) & 0xFFFF) as u32);
            // Keep old fonts alive until after layout() reassigns WM_SETFONT to all children
            let _old_fonts = app.replace_fonts();
            let suggested = lp as *const RECT;
            if !suggested.is_null() {
                let r = &*suggested;
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            app.layout(false);
            return 0;
        }
        WM_CLOSE => {
            if app.mode.get() == Mode::Installing {
                app.request_cancel();
                return 0;
            }
            DestroyWindow(hwnd);
            return 0;
        }
        WM_DESTROY => {
            if let Some(flag) = app.cancel_flag.borrow().as_ref() {
                flag.store(true, Ordering::Release);
            }
            PostQuitMessage(0);
            return 0;
        }
        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        }
        _ => {}
    }

    DefWindowProcW(hwnd, msg, wp, lp)
}

pub fn run_gui(install_dir: PathBuf, repo: String, mpv_pid: u32, owner_hwnd: HWND) -> i32 {
    enable_dpi_awareness();
    let cfg = read_config(&install_dir);
    let init_dpi = query_window_dpi(owner_hwnd);

    let app_ptr = Box::into_raw(Box::new(UpdaterApp {
        install_dir,
        repo,
        mpv_pid,
        owner_hwnd,
        cfg: RefCell::new(cfg),
        hwnd: Cell::new(null_mut()),
        lbl_ver: Cell::new(null_mut()),
        chk_proxy: Cell::new(null_mut()),
        lbl_status: Cell::new(null_mut()),
        btn_check: Cell::new(null_mut()),
        btn_close: Cell::new(null_mut()),
        chk_state: CtrlState::default(),
        btn_check_state: CtrlState::default(),
        btn_close_state: CtrlState::default(),
        bg_brush: OwnedGdi::solid_brush(CLR_BG),
        fonts: RefCell::new(Fonts {
            ui: OwnedGdi::font(13, init_dpi),
            ver: OwnedGdi::font(14, init_dpi),
        }),
        dpi: Cell::new(init_dpi),
        mode: Cell::new(Mode::Idle),
        non_cancellable: Cell::new(false),
        progress_pct: Cell::new(0),
        progress_rc: Cell::new(RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        }),
        cancel_flag: RefCell::new(None),
    }));

    let rc = unsafe {
        let hinst = GetModuleHandleW(null());
        let cls = to_wide("MpvHelperUpdaterWnd");
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.style = CS_HREDRAW | CS_VREDRAW;
        wc.lpfnWndProc = Some(wnd_proc);
        wc.hInstance = hinst;
        wc.hIcon = LoadIconW(null_mut(), IDI_APPLICATION);
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        wc.hbrBackground = (*app_ptr).bg_brush.as_brush();
        wc.lpszClassName = cls.as_ptr();
        if RegisterClassExW(&wc) == 0 {
            drop(Box::from_raw(app_ptr));
            return 1;
        }

        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU;
        let exstyle = if !owner_hwnd.is_null() {
            0
        } else {
            WS_EX_TOOLWINDOW
        };
        let hwnd = CreateWindowExW(
            exstyle,
            cls.as_ptr(),
            to_wide("mpv 检查更新").as_ptr(),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            360,
            180,
            owner_hwnd,
            null_mut(),
            hinst,
            app_ptr as *const _,
        );
        if hwnd.is_null() {
            UnregisterClassW(cls.as_ptr(), hinst);
            drop(Box::from_raw(app_ptr));
            return 1;
        }

        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);
        SetForegroundWindow(hwnd);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            let app = &*app_ptr;
            let main_hwnd = app.hwnd.get();
            if msg.message == WM_KEYDOWN && !main_hwnd.is_null() {
                let mode = app.mode.get();
                if msg.wParam == VK_ESCAPE as usize {
                    if mode == Mode::Idle || (mode == Mode::Installing && !app.non_cancellable.get())
                    {
                        PostMessageW(main_hwnd, WM_CLOSE, 0, 0);
                        continue;
                    }
                } else if msg.wParam == VK_RETURN as usize {
                    let focus = GetFocus();
                    let btn_close = app.btn_close.get();
                    if mode == Mode::Idle {
                        if focus == btn_close {
                            PostMessageW(
                                main_hwnd,
                                WM_COMMAND,
                                ((BN_CLICKED << 16) | (IDC_BTN_CLOSE as u32)) as WPARAM,
                                btn_close as LPARAM,
                            );
                        } else {
                            let btn_check = app.btn_check.get();
                            PostMessageW(
                                main_hwnd,
                                WM_COMMAND,
                                ((BN_CLICKED << 16) | (IDC_BTN_CHECK as u32)) as WPARAM,
                                btn_check as LPARAM,
                            );
                        }
                        continue;
                    } else if mode == Mode::Installing
                        && focus == btn_close
                        && IsWindowEnabled(btn_close) != 0
                    {
                        PostMessageW(
                            main_hwnd,
                            WM_COMMAND,
                            ((BN_CLICKED << 16) | (IDC_BTN_CLOSE as u32)) as WPARAM,
                            btn_close as LPARAM,
                        );
                        continue;
                    }
                }
            }
            if IsDialogMessageW(main_hwnd, &mut msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        UnregisterClassW(cls.as_ptr(), hinst);
        let ret = msg.wParam as i32;
        drop(Box::from_raw(app_ptr));
        ret
    };
    rc
}
