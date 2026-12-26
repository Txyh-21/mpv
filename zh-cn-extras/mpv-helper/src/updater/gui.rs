//! Native Win32 Fluent updater window with instant check, proxy toggle, and built-in
//! live resumable download + SHA-256 verification + ZIP extraction + mpv restart (zero PowerShell).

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
    EnableWindow, GetFocus, SetFocus, VK_ESCAPE, VK_RETURN,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetMessageW, GetWindowLongPtrW, GetWindowLongW, IsDialogMessageW, LoadCursorW, LoadIconW,
    MoveWindow, PostMessageW, PostQuitMessage, RegisterClassExW, SendMessageW, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage, BN_CLICKED,
    BS_DEFPUSHBUTTON, BS_OWNERDRAW, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, GWLP_USERDATA,
    GWL_EXSTYLE, GWL_STYLE, IDCANCEL, IDC_ARROW, IDI_APPLICATION, IDOK, IDYES, MB_ICONINFORMATION,
    MB_ICONQUESTION, MB_ICONWARNING, MB_OK, MB_YESNO, MSG, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOZORDER, SW_HIDE, SW_SHOW, WM_APP, WM_CLOSE, WM_COMMAND, WM_CREATE, WM_CTLCOLORSTATIC,
    WM_DESTROY, WM_DPICHANGED, WM_DRAWITEM, WM_KEYDOWN, WM_PAINT, WM_SETFONT, WNDCLASSEXW,
    WS_CAPTION, WS_CHILD, WS_EX_TOOLWINDOW, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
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
    extract_and_install_zip, read_config, read_local_version, sanitize_tag_for_dir, save_config,
    write_last_check_timestamp, UpdaterConfig,
};
use super::net::{
    check_latest_tag, download_file_resumable, resolve_release_assets, verify_zip_sha256,
    CheckStatus,
};

const IDC_LBL_VER: i32 = 1001;
const IDC_CHK_PROXY: i32 = 1002;
const IDC_BTN_CHECK: i32 = IDOK;
const IDC_BTN_CLOSE: i32 = IDCANCEL;
const IDC_LBL_STATUS: i32 = 1003;

const WM_APP_CHECK_DONE: u32 = WM_APP + 1;
const WM_APP_PROGRESS: u32 = WM_APP + 2;
const WM_APP_INSTALL_DONE: u32 = WM_APP + 3;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Idle,
    Checking,
    Installing,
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

struct UpdaterApp {
    install_dir: PathBuf,
    repo: String,
    mpv_pid: u32,
    owner_hwnd: HWND,
    cfg: UpdaterConfig,

    hwnd: HWND,
    lbl_ver: HWND,
    chk_proxy: HWND,
    lbl_status: HWND,
    btn_check: HWND,
    btn_close: HWND,

    chk_state: Box<CtrlState>,
    btn_check_state: Box<CtrlState>,
    btn_close_state: Box<CtrlState>,

    bg_brush: OwnedGdi,
    font_ui: OwnedGdi,
    font_ver: OwnedGdi,
    dpi: u32,

    mode: Mode,
    progress_pct: u32,
    progress_rc: RECT,
    cancel_flag: Option<Arc<AtomicBool>>,
}

impl UpdaterApp {
    fn scale(&self, px: i32) -> i32 {
        dpi_scale(px, self.dpi)
    }

    fn rebuild_fonts(&mut self) {
        self.font_ui = OwnedGdi::font(13, self.dpi);
        self.font_ver = OwnedGdi::font(14, self.dpi);
    }

    unsafe fn layout(&mut self, center_on_monitor: bool) {
        let installing = self.mode == Mode::Installing;
        let cw = self.scale(if installing { 380 } else { 340 });
        let ch = self.scale(if installing { 166 } else { 142 });

        let mut wr = RECT {
            left: 0,
            top: 0,
            right: cw,
            bottom: ch,
        };
        let style = GetWindowLongW(self.hwnd, GWL_STYLE) as u32;
        let exstyle = GetWindowLongW(self.hwnd, GWL_EXSTYLE) as u32;
        AdjustWindowRectEx(&mut wr, style, 0, exstyle);
        let ww = wr.right - wr.left;
        let wh = wr.bottom - wr.top;

        if center_on_monitor {
            if let Some((x, y)) = calc_centered_pos(self.owner_hwnd, ww, wh) {
                SetWindowPos(self.hwnd, null_mut(), x, y, ww, wh, SWP_NOZORDER | SWP_NOACTIVATE);
            } else {
                SetWindowPos(
                    self.hwnd,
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
                self.hwnd,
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

        if !self.lbl_ver.is_null() {
            SendMessageW(self.lbl_ver, WM_SETFONT, self.font_ver.as_font() as WPARAM, 1);
            MoveWindow(self.lbl_ver, pad_x, self.scale(20), inner_w, self.scale(24), 1);
        }

        if installing {
            if !self.chk_proxy.is_null() {
                ShowWindow(self.chk_proxy, SW_HIDE);
            }
            if !self.btn_check.is_null() {
                ShowWindow(self.btn_check, SW_HIDE);
            }
            if !self.lbl_status.is_null() {
                SendMessageW(self.lbl_status, WM_SETFONT, self.font_ui.as_font() as WPARAM, 1);
                MoveWindow(self.lbl_status, pad_x, self.scale(52), inner_w, self.scale(22), 1);
                ShowWindow(self.lbl_status, SW_SHOW);
            }
            self.progress_rc = RECT {
                left: pad_x,
                top: self.scale(84),
                right: pad_x + inner_w,
                bottom: self.scale(94),
            };
            if !self.btn_close.is_null() {
                SendMessageW(self.btn_close, WM_SETFONT, self.font_ui.as_font() as WPARAM, 1);
                SetWindowTextW(self.btn_close, to_wide("取消").as_ptr());
                MoveWindow(
                    self.btn_close,
                    pad_x + inner_w - btn_close_w,
                    self.scale(116),
                    btn_close_w,
                    btn_h,
                    1,
                );
            }
        } else {
            self.progress_rc = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            if !self.lbl_status.is_null() {
                ShowWindow(self.lbl_status, SW_HIDE);
            }
            if !self.chk_proxy.is_null() {
                SendMessageW(self.chk_proxy, WM_SETFONT, self.font_ui.as_font() as WPARAM, 1);
                MoveWindow(
                    self.chk_proxy,
                    pad_x,
                    self.scale(52),
                    self.scale(160),
                    self.scale(24),
                    1,
                );
                ShowWindow(self.chk_proxy, SW_SHOW);
            }
            let btn_y = self.scale(90);
            if !self.btn_check.is_null() {
                SendMessageW(self.btn_check, WM_SETFONT, self.font_ui.as_font() as WPARAM, 1);
                MoveWindow(
                    self.btn_check,
                    pad_x + inner_w - btn_close_w - btn_gap - btn_check_w,
                    btn_y,
                    btn_check_w,
                    btn_h,
                    1,
                );
                ShowWindow(self.btn_check, SW_SHOW);
            }
            if !self.btn_close.is_null() {
                SendMessageW(self.btn_close, WM_SETFONT, self.font_ui.as_font() as WPARAM, 1);
                SetWindowTextW(self.btn_close, to_wide("关闭").as_ptr());
                MoveWindow(
                    self.btn_close,
                    pad_x + inner_w - btn_close_w,
                    btn_y,
                    btn_close_w,
                    btn_h,
                    1,
                );
            }
        }
        InvalidateRect(self.hwnd, null(), 1);
    }

    unsafe fn set_checking_ui(&mut self, checking: bool) {
        self.mode = if checking { Mode::Checking } else { Mode::Idle };
        EnableWindow(self.btn_check, (!checking) as i32);
        EnableWindow(self.chk_proxy, (!checking) as i32);
        SetWindowTextW(
            self.btn_check,
            to_wide(if checking { "检查中..." } else { "检查更新" }).as_ptr(),
        );
        InvalidateRect(self.btn_check, null(), 0);
        InvalidateRect(self.chk_proxy, null(), 0);
    }

    unsafe fn start_check(&mut self) {
        if self.mode != Mode::Idle {
            return;
        }
        let _ = save_config(&self.install_dir, &self.cfg);
        self.set_checking_ui(true);

        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel_flag = Some(cancel.clone());

        let hwnd_raw = self.hwnd as usize;
        let repo = self.repo.clone();
        let use_proxy = self.cfg.use_proxy;
        let proxy_url = self.cfg.proxy_url.clone();

        thread::spawn(move || {
            let status = check_latest_tag(&repo, use_proxy, &proxy_url);
            if !cancel.load(Ordering::Relaxed) {
                let boxed = Box::into_raw(Box::new(status));
                if PostMessageW(hwnd_raw as HWND, WM_APP_CHECK_DONE, 0, boxed as LPARAM) == 0 {
                    let _ = Box::from_raw(boxed);
                }
            }
        });
    }

    unsafe fn start_install(&mut self, latest_tag: String) {
        self.mode = Mode::Installing;
        self.progress_pct = 0;
        let title = format!("正在升级至 {latest_tag}");
        SetWindowTextW(self.lbl_ver, to_wide(&title).as_ptr());
        SetWindowTextW(self.lbl_status, to_wide("正在获取更新包信息...").as_ptr());
        self.layout(true);

        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel_flag = Some(cancel.clone());

        let hwnd_raw = self.hwnd as usize;
        let install_dir = self.install_dir.clone();
        let repo = self.repo.clone();
        let mpv_pid = self.mpv_pid;
        let use_proxy = self.cfg.use_proxy;
        let proxy_url = self.cfg.proxy_url.clone();

        thread::spawn(move || {
            let post_progress = |pct: u32, text: String| {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let boxed = Box::into_raw(Box::new(ProgressUpdate { percent: pct, text }));
                if PostMessageW(hwnd_raw as HWND, WM_APP_PROGRESS, 0, boxed as LPARAM) == 0 {
                    let _ = Box::from_raw(boxed);
                }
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
            );
            let boxed = Box::into_raw(Box::new(outcome));
            if PostMessageW(hwnd_raw as HWND, WM_APP_INSTALL_DONE, 0, boxed as LPARAM) == 0 {
                let _ = Box::from_raw(boxed);
            }
        });
    }

    unsafe fn handle_check_done(&mut self, status: CheckStatus) {
        self.cancel_flag = None;
        self.set_checking_ui(false);

        match status {
            CheckStatus::Ok { latest_tag } => {
                write_last_check_timestamp(&self.install_dir);
                let local_ver = read_local_version(&self.install_dir);
                SetWindowTextW(self.lbl_ver, to_wide(&format!("当前版本：{local_ver}")).as_ptr());

                if local_ver == latest_tag {
                    msg_box(
                        self.hwnd,
                        &format!("当前已是最新版本 ({local_ver})，无需更新。"),
                        "检查更新",
                        MB_OK | MB_ICONINFORMATION,
                    );
                } else {
                    let prompt = format!(
                        "检测到新版本：{latest_tag}\n当前版本：{local_ver}\n\n是否立即下载并更新？（将保留你的个人配置，支持断点续传）"
                    );
                    if msg_box(self.hwnd, &prompt, "发现新版本", MB_YESNO | MB_ICONQUESTION) == IDYES {
                        self.start_install(latest_tag);
                    }
                }
            }
            CheckStatus::RateLimit { message, .. } | CheckStatus::Error { message } => {
                msg_box(
                    self.hwnd,
                    &format!("检查更新失败：\n{message}"),
                    "检查更新失败",
                    MB_OK | MB_ICONWARNING,
                );
            }
        }
    }

    unsafe fn handle_install_done(&mut self, out: InstallOutcome) {
        self.cancel_flag = None;
        if out.ok {
            DestroyWindow(self.hwnd);
            return;
        }
        if !out.cancelled {
            msg_box(
                self.hwnd,
                &format!("更新失败：\n{}", out.message),
                "更新失败",
                MB_OK | MB_ICONWARNING,
            );
        }
        // Restore idle state so user can retry or toggle proxy
        self.mode = Mode::Idle;
        let local_ver = read_local_version(&self.install_dir);
        SetWindowTextW(self.lbl_ver, to_wide(&format!("当前版本：{local_ver}")).as_ptr());
        EnableWindow(self.btn_close, 1);
        self.layout(true);
    }
}

fn run_native_install_pipeline(
    install_dir: &PathBuf,
    repo: &str,
    latest_tag: &str,
    mpv_pid: u32,
    use_proxy: bool,
    proxy_url: &str,
    cancel: &AtomicBool,
    post_progress: &dyn Fn(u32, String),
) -> InstallOutcome {
    let assets = match resolve_release_assets(repo, latest_tag, use_proxy, proxy_url) {
        Ok(a) => a,
        Err(e) => {
            return InstallOutcome {
                ok: false,
                cancelled: cancel.load(Ordering::Relaxed),
                message: e,
            };
        }
    };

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
            cancelled: cancel.load(Ordering::Relaxed),
            message: e,
        };
    }

    if cancel.load(Ordering::Relaxed) {
        return InstallOutcome {
            ok: false,
            cancelled: true,
            message: String::new(),
        };
    }

    // Verify SHA-256; if resumed cache was corrupt, re-download cleanly once
    post_progress(78, "正在校验 SHA-256 完整性...".into());
    match verify_zip_sha256(
        assets.sha_url.as_deref(),
        &assets.zip_name,
        &zip_path,
        use_proxy,
        proxy_url,
    ) {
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
                    cancelled: cancel.load(Ordering::Relaxed),
                    message: e,
                };
            }
            post_progress(78, "正在重新校验 SHA-256...".into());
            match verify_zip_sha256(
                assets.sha_url.as_deref(),
                &assets.zip_name,
                &zip_path,
                use_proxy,
                proxy_url,
            ) {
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

    // Close running mpv before overwriting binaries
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
        let app_ptr = (*cs).lpCreateParams as *mut UpdaterApp;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, app_ptr as isize);
        let app = &mut *app_ptr;
        app.hwnd = hwnd;
        app.dpi = query_window_dpi(hwnd);
        app.rebuild_fonts();
        enable_rounded_corners(hwnd);

        let local_ver = read_local_version(&app.install_dir);
        let static_cls = to_wide("STATIC");
        let btn_cls = to_wide("BUTTON");

        app.lbl_ver = CreateWindowExW(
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

        app.lbl_status = CreateWindowExW(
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

        app.chk_proxy = CreateWindowExW(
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

        app.btn_check = CreateWindowExW(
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

        app.btn_close = CreateWindowExW(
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

        attach_hover_subclass(app.chk_proxy, 1, &mut *app.chk_state);
        attach_hover_subclass(app.btn_check, 2, &mut *app.btn_check_state);
        attach_hover_subclass(app.btn_close, 3, &mut *app.btn_close_state);

        app.layout(true);
        SetFocus(app.btn_check);
        return 0;
    }

    let app_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut UpdaterApp;
    if app_ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let app = &mut *app_ptr;

    match msg {
        WM_CTLCOLORSTATIC => {
            let hdc = wp as windows_sys::Win32::Graphics::Gdi::HDC;
            let ctl = lp as HWND;
            SetBkColor(hdc, CLR_BG);
            SetTextColor(
                hdc,
                if ctl == app.lbl_status {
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
            if app.mode == Mode::Installing && app.progress_rc.right > app.progress_rc.left {
                draw_rounded_progress_bar(hdc, app.progress_rc, app.progress_pct, app.bg_brush.as_brush());
            }
            EndPaint(hwnd, &ps);
            return 0;
        }
        WM_DRAWITEM => {
            let dis = &*(lp as *const DRAWITEMSTRUCT);
            if dis.CtlType == ODT_BUTTON {
                match dis.CtlID as i32 {
                    IDC_BTN_CHECK => {
                        draw_rounded_button(
                            dis,
                            true,
                            Some(&app.btn_check_state),
                            app.bg_brush.as_brush(),
                            app.font_ui.as_font(),
                            app.dpi,
                        );
                        return 1;
                    }
                    IDC_BTN_CLOSE => {
                        draw_rounded_button(
                            dis,
                            false,
                            Some(&app.btn_close_state),
                            app.bg_brush.as_brush(),
                            app.font_ui.as_font(),
                            app.dpi,
                        );
                        return 1;
                    }
                    IDC_CHK_PROXY => {
                        draw_win11_checkbox(
                            dis,
                            app.cfg.use_proxy,
                            &app.chk_state,
                            app.bg_brush.as_brush(),
                            app.font_ui.as_font(),
                            app.dpi,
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
            if id == IDC_CHK_PROXY && code == BN_CLICKED && app.mode == Mode::Idle {
                app.cfg.use_proxy = !app.cfg.use_proxy;
                let _ = save_config(&app.install_dir, &app.cfg);
                InvalidateRect(app.chk_proxy, null(), 0);
                return 0;
            }
            if id == IDC_BTN_CHECK && code == BN_CLICKED {
                app.start_check();
                return 0;
            }
            if id == IDC_BTN_CLOSE && code == BN_CLICKED {
                if app.mode == Mode::Installing {
                    if let Some(flag) = &app.cancel_flag {
                        flag.store(true, Ordering::Relaxed);
                        EnableWindow(app.btn_close, 0);
                        SetWindowTextW(app.lbl_status, to_wide("正在取消，已保留下载进度...").as_ptr());
                    }
                } else {
                    DestroyWindow(hwnd);
                }
                return 0;
            }
        }
        WM_APP_CHECK_DONE => {
            let status = *Box::from_raw(lp as *mut CheckStatus);
            app.handle_check_done(status);
            return 0;
        }
        WM_APP_PROGRESS => {
            let upd = *Box::from_raw(lp as *mut ProgressUpdate);
            app.progress_pct = upd.percent;
            SetWindowTextW(app.lbl_status, to_wide(&upd.text).as_ptr());
            InvalidateRect(hwnd, &app.progress_rc, 0);
            return 0;
        }
        WM_APP_INSTALL_DONE => {
            let out = *Box::from_raw(lp as *mut InstallOutcome);
            app.handle_install_done(out);
            return 0;
        }
        WM_DPICHANGED => {
            app.dpi = ((wp >> 16) & 0xFFFF) as u32;
            app.rebuild_fonts();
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
            if app.mode == Mode::Installing {
                if let Some(flag) = &app.cancel_flag {
                    flag.store(true, Ordering::Relaxed);
                    EnableWindow(app.btn_close, 0);
                    SetWindowTextW(app.lbl_status, to_wide("正在取消，已保留下载进度...").as_ptr());
                }
                return 0;
            }
            DestroyWindow(hwnd);
            return 0;
        }
        WM_DESTROY => {
            if let Some(flag) = &app.cancel_flag {
                flag.store(true, Ordering::Relaxed);
            }
            PostQuitMessage(0);
            return 0;
        }
        _ => {}
    }

    DefWindowProcW(hwnd, msg, wp, lp)
}

pub fn run_gui(install_dir: PathBuf, repo: String, mpv_pid: u32, owner_hwnd: HWND) -> i32 {
    enable_dpi_awareness();
    let cfg = read_config(&install_dir);
    let init_dpi = query_window_dpi(owner_hwnd);

    let mut app = Box::new(UpdaterApp {
        install_dir,
        repo,
        mpv_pid,
        owner_hwnd,
        cfg,
        hwnd: null_mut(),
        lbl_ver: null_mut(),
        chk_proxy: null_mut(),
        lbl_status: null_mut(),
        btn_check: null_mut(),
        btn_close: null_mut(),
        chk_state: Box::default(),
        btn_check_state: Box::default(),
        btn_close_state: Box::default(),
        bg_brush: OwnedGdi::solid_brush(CLR_BG),
        font_ui: OwnedGdi::font(13, init_dpi),
        font_ver: OwnedGdi::font(14, init_dpi),
        dpi: init_dpi,
        mode: Mode::Idle,
        progress_pct: 0,
        progress_rc: RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
        cancel_flag: None,
    });

    unsafe {
        let hinst = GetModuleHandleW(null());
        let cls = to_wide("MpvHelperUpdaterWnd");
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.style = CS_HREDRAW | CS_VREDRAW;
        wc.lpfnWndProc = Some(wnd_proc);
        wc.hInstance = hinst;
        wc.hIcon = LoadIconW(null_mut(), IDI_APPLICATION);
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        wc.hbrBackground = app.bg_brush.as_brush();
        wc.lpszClassName = cls.as_ptr();
        if RegisterClassExW(&wc) == 0 {
            return 1;
        }

        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU;
        let exstyle = if !owner_hwnd.is_null() {
            0
        } else {
            WS_EX_TOOLWINDOW
        };
        let app_ptr: *mut UpdaterApp = &mut *app;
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
            return 1;
        }

        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);
        SetForegroundWindow(hwnd);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.message == WM_KEYDOWN && !app.hwnd.is_null() && app.mode == Mode::Idle {
                if msg.wParam == VK_ESCAPE as usize {
                    PostMessageW(app.hwnd, WM_CLOSE, 0, 0);
                    continue;
                }
                if msg.wParam == VK_RETURN as usize {
                    let focus = GetFocus();
                    if focus == app.btn_close {
                        PostMessageW(
                            app.hwnd,
                            WM_COMMAND,
                            ((BN_CLICKED << 16) | (IDC_BTN_CLOSE as u32)) as WPARAM,
                            app.btn_close as LPARAM,
                        );
                    } else {
                        PostMessageW(
                            app.hwnd,
                            WM_COMMAND,
                            ((BN_CLICKED << 16) | (IDC_BTN_CHECK as u32)) as WPARAM,
                            app.btn_check as LPARAM,
                        );
                    }
                    continue;
                }
            }
            if IsDialogMessageW(app.hwnd, &mut msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        msg.wParam as i32
    }
}
