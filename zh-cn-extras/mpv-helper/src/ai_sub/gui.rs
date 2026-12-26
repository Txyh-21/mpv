//! Native Win32 HiDPI Fluent settings dialog for AI subtitle translation.
//!
//! Exit codes:
//!   10 + stdout "TRANSLATE\t<sid>\n" -> user clicked "保存并翻译"
//!   0                                -> user clicked "保存"
//!   2                                -> user clicked "关闭" / cancelled

use std::fs;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

use serde::Deserialize;
use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{InvalidateRect, SetBkColor, SetTextColor, UpdateWindow, HDC};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemServices::{SS_ENDELLIPSIS, SS_LEFT, SS_NOPREFIX};
use windows_sys::Win32::UI::Controls::{
    InitCommonControlsEx, DRAWITEMSTRUCT, EM_SETCUEBANNER, EM_SETPASSWORDCHAR, ICC_STANDARD_CLASSES,
    INITCOMMONCONTROLSEX, ODT_BUTTON,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetMessageW, GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, IsDialogMessageW,
    IsWindow, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassExW, SendMessageW,
    SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow,
    TranslateMessage, BM_GETCHECK, BM_SETCHECK, BN_CLICKED, BS_AUTOCHECKBOX, BS_OWNERDRAW,
    CBN_SELCHANGE, CBS_DROPDOWNLIST, CB_ADDSTRING, CB_GETCURSEL, CB_SETCURSEL, ES_AUTOHSCROLL,
    ES_PASSWORD, GWLP_USERDATA, IDCANCEL, IDC_ARROW, MSG, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER,
    SW_HIDE, SW_SHOW, WM_APP, WM_CLOSE, WM_COMMAND, WM_CREATE, WM_CTLCOLORBTN, WM_CTLCOLORSTATIC,
    WM_DESTROY, WM_DRAWITEM, WM_SETFONT, WNDCLASSEXW, WS_CAPTION, WS_CHILD, WS_EX_CLIENTEDGE,
    WS_EX_TOOLWINDOW, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

use crate::win32::ui::{
    attach_hover_subclass, draw_rounded_button, CtrlState, OwnedGdi, CLR_BG, CLR_ERR, CLR_OK,
    CLR_TEXT, CLR_TEXT_MUTED,
};
use crate::win32::{
    calc_centered_pos, dpi_scale, enable_dpi_awareness, enable_rounded_corners, from_wide_slice,
    query_window_dpi, to_wide, write_stdout_utf8,
};

use super::config::{build_endpoint_url, is_local_endpoint, AiSubConfig};
use super::http::chat_request;
use super::openai::{build_test_request_json, check_test_reply};

const IDC_CMB_TRACK: i32 = 2001;
const IDC_CMB_LANG: i32 = 2002;
const IDC_EDT_CUSTOM_LANG: i32 = 2003;
const IDC_CMB_STYLE: i32 = 2004;
const IDC_EDT_BASE_URL: i32 = 2005;
const IDC_EDT_API_KEY: i32 = 2006;
const IDC_BTN_TOGGLE_KEY: i32 = 2007;
const IDC_EDT_MODEL: i32 = 2008;
const IDC_CHK_PROXY: i32 = 2009;
const IDC_CHK_SAVE_NEXT: i32 = 2010;
const IDC_CHK_KEEP_ASS: i32 = 2011;
const IDC_BTN_TRANSLATE: i32 = 2012;
const IDC_BTN_SAVE: i32 = 2013;
const IDC_BTN_CLOSE: i32 = 2014;
const IDC_BTN_TEST: i32 = 2015;
const IDC_LBL_TEST_STATUS: i32 = 2016;
const IDC_CMB_THINKING: i32 = 2017;

const WM_APP_TEST_DONE: u32 = WM_APP + 10;

const PRESET_LANGS: &[&str] = &[
    "简体中文",
    "繁体中文",
    "英语",
    "日语",
    "韩语",
    "法语",
    "德语",
    "西班牙语",
    "俄语",
    "自定义",
];

const THINKING_OPTIONS: &[(&str, &str)] = &[
    ("默认（不指定）", "auto"),
    ("关闭 (off)", "none"),
    ("低 (low)", "low"),
    ("中 (medium)", "medium"),
    ("高 (high)", "high"),
];

#[derive(Deserialize)]
struct TrackItem {
    id: i32,
    label: String,
}

struct TestApiResult {
    ok: bool,
    message: String,
}

struct SettingsApp {
    config_path: PathBuf,
    cfg: AiSubConfig,
    tracks: Vec<TrackItem>,

    dpi: u32,
    bg_brush: OwnedGdi,
    font_ui: OwnedGdi,
    font_small: OwnedGdi,

    hwnd: HWND,
    cmb_track: HWND,
    cmb_lang: HWND,
    edt_custom_lang: HWND,
    cmb_style: HWND,
    edt_base_url: HWND,
    edt_api_key: HWND,
    btn_toggle_key: HWND,
    edt_model: HWND,
    cmb_thinking: HWND,
    chk_proxy: HWND,
    chk_save_next: HWND,
    chk_keep_ass: HWND,
    btn_translate: HWND,
    btn_save: HWND,
    btn_close: HWND,
    btn_test: HWND,
    lbl_test_status: HWND,

    st_translate: Box<CtrlState>,
    st_save: Box<CtrlState>,
    st_close: Box<CtrlState>,
    st_toggle: Box<CtrlState>,
    st_test: Box<CtrlState>,

    key_visible: bool,
    testing: bool,
    test_color: COLORREF,
    closing: Arc<AtomicBool>,
    exit_code: i32,
    selected_sid: i32,
}

impl SettingsApp {
    fn scale(&self, px: i32) -> i32 {
        dpi_scale(px, self.dpi)
    }

    unsafe fn add_label(
        &self,
        parent: HWND,
        text: &str,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        small: bool,
    ) -> HWND {
        let hw = CreateWindowExW(
            0,
            to_wide("STATIC").as_ptr(),
            to_wide(text).as_ptr(),
            WS_CHILD | WS_VISIBLE | SS_LEFT,
            self.scale(x),
            self.scale(y),
            self.scale(w),
            self.scale(h),
            parent,
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        let font = if small {
            self.font_small.as_font()
        } else {
            self.font_ui.as_font()
        };
        SendMessageW(hw, WM_SETFONT, font as WPARAM, 1);
        hw
    }

    unsafe fn add_button(
        &self,
        parent: HWND,
        text: &str,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        id: i32,
        st: *mut CtrlState,
    ) -> HWND {
        let hw = CreateWindowExW(
            0,
            to_wide("BUTTON").as_ptr(),
            to_wide(text).as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW as u32,
            self.scale(x),
            self.scale(y),
            self.scale(w),
            self.scale(h),
            parent,
            id as isize as _,
            GetModuleHandleW(null()),
            null(),
        );
        attach_hover_subclass(hw, 1, st);
        hw
    }

    unsafe fn add_checkbox(
        &self,
        parent: HWND,
        text: &str,
        x: i32,
        y: i32,
        w: i32,
        id: i32,
        checked: bool,
    ) -> HWND {
        let hw = CreateWindowExW(
            0,
            to_wide("BUTTON").as_ptr(),
            to_wide(text).as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_AUTOCHECKBOX as u32,
            self.scale(x),
            self.scale(y),
            self.scale(w),
            self.scale(24),
            parent,
            id as isize as _,
            GetModuleHandleW(null()),
            null(),
        );
        SendMessageW(hw, WM_SETFONT, self.font_ui.as_font() as WPARAM, 1);
        SendMessageW(hw, BM_SETCHECK, if checked { 1 } else { 0 }, 0);
        hw
    }

    unsafe fn update_custom_lang_enabled(&self) {
        let sel = SendMessageW(self.cmb_lang, CB_GETCURSEL, 0, 0) as usize;
        let is_custom = sel == PRESET_LANGS.len() - 1;
        SetWindowPos(
            self.cmb_lang,
            null_mut(),
            0,
            0,
            self.scale(if is_custom { 170 } else { 372 }),
            self.scale(260),
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        EnableWindow(self.edt_custom_lang, is_custom as i32);
        ShowWindow(self.edt_custom_lang, if is_custom { SW_SHOW } else { SW_HIDE });
    }

    unsafe fn read_api_fields(&self) -> (String, String, String, String, bool) {
        let mut base_url = get_edit_string(self.edt_base_url);
        if base_url.is_empty() {
            base_url = "https://api.openai.com/v1".into();
        }
        let api_key = get_edit_string(self.edt_api_key);
        let mut model = get_edit_string(self.edt_model);
        if model.is_empty() {
            model = "gpt-4o-mini".into();
        }
        let think_idx = SendMessageW(self.cmb_thinking, CB_GETCURSEL, 0, 0) as usize;
        let reasoning = THINKING_OPTIONS
            .get(think_idx)
            .map(|o| o.1)
            .unwrap_or("auto")
            .to_string();
        let use_proxy = SendMessageW(self.chk_proxy, BM_GETCHECK, 0, 0) == 1;
        (base_url, api_key, model, reasoning, use_proxy)
    }

    unsafe fn collect_and_save(&mut self) {
        let lang_idx = SendMessageW(self.cmb_lang, CB_GETCURSEL, 0, 0) as usize;
        if let Some(&lang) = PRESET_LANGS.get(lang_idx) {
            self.cfg.target_lang = lang.to_string();
        }
        self.cfg.custom_lang = get_edit_string(self.edt_custom_lang);

        let style_idx = SendMessageW(self.cmb_style, CB_GETCURSEL, 0, 0);
        self.cfg.output_mode = if style_idx == 1 {
            "bilingual".into()
        } else {
            "pure".into()
        };

        let (base_url, api_key, model, reasoning, use_proxy) = self.read_api_fields();
        self.cfg.api_base_url = base_url;
        self.cfg.api_key = api_key;
        self.cfg.model = model;
        self.cfg.reasoning_effort = reasoning;
        self.cfg.use_proxy = use_proxy;
        self.cfg.save_next_to_video = SendMessageW(self.chk_save_next, BM_GETCHECK, 0, 0) == 1;
        self.cfg.preserve_ass_styles = SendMessageW(self.chk_keep_ass, BM_GETCHECK, 0, 0) == 1;

        let trk_idx = SendMessageW(self.cmb_track, CB_GETCURSEL, 0, 0) as isize;
        self.selected_sid = if trk_idx > 0 && (trk_idx as usize) <= self.tracks.len() {
            self.tracks[(trk_idx - 1) as usize].id
        } else {
            0
        };

        let _ = self.cfg.save(&self.config_path);
    }

    fn btn_state_for_id(&self, id: i32) -> Option<&CtrlState> {
        match id {
            IDC_BTN_TRANSLATE => Some(&self.st_translate),
            IDC_BTN_SAVE => Some(&self.st_save),
            IDC_BTN_CLOSE => Some(&self.st_close),
            IDC_BTN_TOGGLE_KEY => Some(&self.st_toggle),
            IDC_BTN_TEST => Some(&self.st_test),
            _ => None,
        }
    }
}

unsafe fn get_edit_string(hwnd: HWND) -> String {
    let len = GetWindowTextLengthW(hwnd);
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (len + 1) as usize];
    GetWindowTextW(hwnd, buf.as_mut_ptr(), len + 1);
    from_wide_slice(&buf).trim().to_string()
}

fn clean_test_reply(raw: &str) -> String {
    let cleaned = raw.replace("&nbsp;", " ");
    let mut out = String::new();
    for part in cleaned.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(part);
        if out.len() >= 200 {
            break;
        }
    }
    out
}

fn load_tracks(path: &str) -> Vec<TrackItem> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let text = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    let mut items: Vec<TrackItem> = serde_json::from_str(text).unwrap_or_default();
    items.retain(|t| t.id > 0 && !t.label.trim().is_empty());
    for t in &mut items {
        t.label = t.label.replace(['\r', '\n', '\t'], " ");
    }
    items
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_CREATE {
        let cs = lp as *const windows_sys::Win32::UI::WindowsAndMessaging::CREATESTRUCTW;
        let app_ptr = (*cs).lpCreateParams as *mut SettingsApp;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, app_ptr as isize);
        let app = &mut *app_ptr;
        app.hwnd = hwnd;
        app.dpi = query_window_dpi(hwnd);
        app.font_ui = OwnedGdi::font(14, app.dpi);
        app.font_small = OwnedGdi::font(12, app.dpi);

        let hinst = GetModuleHandleW(null());
        let cmb_cls = to_wide("COMBOBOX");
        let edt_cls = to_wide("EDIT");
        let empty = to_wide("");

        let (lx, lw, rx, rw) = (24, 112, 144, 372);
        let mut y = 20;
        let row = 38;

        // Row 1: Source subtitle track
        app.add_label(hwnd, "待翻译字幕", lx, y + 4, lw, 22, false);
        app.cmb_track = CreateWindowExW(
            0,
            cmb_cls.as_ptr(),
            null(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | CBS_DROPDOWNLIST as u32 | WS_VSCROLL,
            app.scale(rx),
            app.scale(y),
            app.scale(rw),
            app.scale(220),
            hwnd,
            IDC_CMB_TRACK as isize as _,
            hinst,
            null(),
        );
        SendMessageW(app.cmb_track, WM_SETFONT, app.font_ui.as_font() as WPARAM, 1);
        SendMessageW(
            app.cmb_track,
            CB_ADDSTRING,
            0,
            to_wide("自动（当前选中字幕）").as_ptr() as LPARAM,
        );
        for t in &app.tracks {
            SendMessageW(app.cmb_track, CB_ADDSTRING, 0, to_wide(&t.label).as_ptr() as LPARAM);
        }
        SendMessageW(app.cmb_track, CB_SETCURSEL, 0, 0);
        y += row;

        // Row 2: Target language + custom edit
        app.add_label(hwnd, "目标语言", lx, y + 4, lw, 22, false);
        app.cmb_lang = CreateWindowExW(
            0,
            cmb_cls.as_ptr(),
            null(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | CBS_DROPDOWNLIST as u32 | WS_VSCROLL,
            app.scale(rx),
            app.scale(y),
            app.scale(rw),
            app.scale(260),
            hwnd,
            IDC_CMB_LANG as isize as _,
            hinst,
            null(),
        );
        SendMessageW(app.cmb_lang, WM_SETFONT, app.font_ui.as_font() as WPARAM, 1);
        let mut sel_lang = 0usize;
        for (idx, &lang) in PRESET_LANGS.iter().enumerate() {
            SendMessageW(app.cmb_lang, CB_ADDSTRING, 0, to_wide(lang).as_ptr() as LPARAM);
            if app.cfg.target_lang == lang {
                sel_lang = idx;
            }
        }
        SendMessageW(app.cmb_lang, CB_SETCURSEL, sel_lang, 0);

        app.edt_custom_lang = CreateWindowExW(
            WS_EX_CLIENTEDGE,
            edt_cls.as_ptr(),
            empty.as_ptr(),
            WS_CHILD | WS_TABSTOP | ES_AUTOHSCROLL as u32,
            app.scale(rx + 180),
            app.scale(y),
            app.scale(rw - 180),
            app.scale(28),
            hwnd,
            IDC_EDT_CUSTOM_LANG as isize as _,
            hinst,
            null(),
        );
        SendMessageW(app.edt_custom_lang, WM_SETFONT, app.font_ui.as_font() as WPARAM, 1);
        SendMessageW(
            app.edt_custom_lang,
            EM_SETCUEBANNER,
            1,
            to_wide("自定义目标语言名称").as_ptr() as LPARAM,
        );
        SetWindowTextW(app.edt_custom_lang, to_wide(&app.cfg.custom_lang).as_ptr());
        app.update_custom_lang_enabled();
        y += row;

        // Row 3: Output style
        app.add_label(hwnd, "输出样式", lx, y + 4, lw, 22, false);
        app.cmb_style = CreateWindowExW(
            0,
            cmb_cls.as_ptr(),
            null(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | CBS_DROPDOWNLIST as u32,
            app.scale(rx),
            app.scale(y),
            app.scale(rw),
            app.scale(120),
            hwnd,
            IDC_CMB_STYLE as isize as _,
            hinst,
            null(),
        );
        SendMessageW(app.cmb_style, WM_SETFONT, app.font_ui.as_font() as WPARAM, 1);
        SendMessageW(app.cmb_style, CB_ADDSTRING, 0, to_wide("仅译文（默认）").as_ptr() as LPARAM);
        SendMessageW(
            app.cmb_style,
            CB_ADDSTRING,
            0,
            to_wide("双语（译文 + 原文）").as_ptr() as LPARAM,
        );
        SendMessageW(app.cmb_style, CB_SETCURSEL, if app.cfg.is_bilingual() { 1 } else { 0 }, 0);
        y += row + 6;

        // Row 4: API Base URL
        app.add_label(hwnd, "API Base URL", lx, y + 4, lw, 22, false);
        app.edt_base_url = CreateWindowExW(
            WS_EX_CLIENTEDGE,
            edt_cls.as_ptr(),
            empty.as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32,
            app.scale(rx),
            app.scale(y),
            app.scale(rw),
            app.scale(28),
            hwnd,
            IDC_EDT_BASE_URL as isize as _,
            hinst,
            null(),
        );
        SendMessageW(app.edt_base_url, WM_SETFONT, app.font_ui.as_font() as WPARAM, 1);
        SetWindowTextW(app.edt_base_url, to_wide(&app.cfg.api_base_url).as_ptr());
        y += row;

        // Row 5: API Key + Show/Hide
        app.add_label(hwnd, "API Key", lx, y + 4, lw, 22, false);
        app.edt_api_key = CreateWindowExW(
            WS_EX_CLIENTEDGE,
            edt_cls.as_ptr(),
            empty.as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32 | ES_PASSWORD as u32,
            app.scale(rx),
            app.scale(y),
            app.scale(rw - 72),
            app.scale(28),
            hwnd,
            IDC_EDT_API_KEY as isize as _,
            hinst,
            null(),
        );
        SendMessageW(app.edt_api_key, WM_SETFONT, app.font_ui.as_font() as WPARAM, 1);
        SetWindowTextW(app.edt_api_key, to_wide(&app.cfg.api_key).as_ptr());

        let st_toggle: *mut CtrlState = &mut *app.st_toggle;
        app.btn_toggle_key =
            app.add_button(hwnd, "显示", rx + rw - 64, y, 64, 28, IDC_BTN_TOGGLE_KEY, st_toggle);
        y += row;

        // Row 6: Model
        app.add_label(hwnd, "模型 (Model)", lx, y + 4, lw, 22, false);
        app.edt_model = CreateWindowExW(
            WS_EX_CLIENTEDGE,
            edt_cls.as_ptr(),
            empty.as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32,
            app.scale(rx),
            app.scale(y),
            app.scale(rw),
            app.scale(28),
            hwnd,
            IDC_EDT_MODEL as isize as _,
            hinst,
            null(),
        );
        SendMessageW(app.edt_model, WM_SETFONT, app.font_ui.as_font() as WPARAM, 1);
        SetWindowTextW(app.edt_model, to_wide(&app.cfg.model).as_ptr());
        y += row;

        // Row 7: Thinking Effort
        app.add_label(hwnd, "思考强度", lx, y + 4, lw, 22, false);
        app.cmb_thinking = CreateWindowExW(
            0,
            cmb_cls.as_ptr(),
            null(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | CBS_DROPDOWNLIST as u32,
            app.scale(rx),
            app.scale(y),
            app.scale(rw),
            app.scale(180),
            hwnd,
            IDC_CMB_THINKING as isize as _,
            hinst,
            null(),
        );
        SendMessageW(app.cmb_thinking, WM_SETFONT, app.font_ui.as_font() as WPARAM, 1);
        let mut sel_think = 0usize;
        for (idx, &(label, val)) in THINKING_OPTIONS.iter().enumerate() {
            SendMessageW(app.cmb_thinking, CB_ADDSTRING, 0, to_wide(label).as_ptr() as LPARAM);
            if app.cfg.reasoning_effort == val || (idx == 1 && app.cfg.reasoning_effort == "off") {
                sel_think = idx;
            }
        }
        SendMessageW(app.cmb_thinking, CB_SETCURSEL, sel_think, 0);
        y += row + 6;

        // Checkboxes
        app.chk_proxy = app.add_checkbox(
            hwnd,
            "启用系统代理（读取 Windows 系统代理）",
            rx,
            y,
            rw,
            IDC_CHK_PROXY,
            app.cfg.use_proxy,
        );
        y += 30;
        app.chk_save_next = app.add_checkbox(
            hwnd,
            "保存到视频同目录（默认保存至临时缓存目录）",
            rx,
            y,
            rw,
            IDC_CHK_SAVE_NEXT,
            app.cfg.save_next_to_video,
        );
        y += 30;
        app.chk_keep_ass = app.add_checkbox(
            hwnd,
            "保留原 ASS 样式与位置标签",
            rx,
            y,
            rw,
            IDC_CHK_KEEP_ASS,
            app.cfg.preserve_ass_styles,
        );
        y += 36;

        // Hint
        app.add_label(
            hwnd,
            "说明：简繁中文互转自动使用本地 OpenCC 词库，不消耗 API；所有选项自动全局记住。",
            lx,
            y,
            492,
            20,
            true,
        );
        y += 24;

        // API Test status label
        app.lbl_test_status = CreateWindowExW(
            0,
            to_wide("STATIC").as_ptr(),
            empty.as_ptr(),
            WS_CHILD | WS_VISIBLE | SS_LEFT | SS_ENDELLIPSIS | SS_NOPREFIX,
            app.scale(lx),
            app.scale(y),
            app.scale(492),
            app.scale(22),
            hwnd,
            IDC_LBL_TEST_STATUS as isize as _,
            hinst,
            null(),
        );
        SendMessageW(app.lbl_test_status, WM_SETFONT, app.font_small.as_font() as WPARAM, 1);
        y += 30;

        // Bottom buttons
        let st_test: *mut CtrlState = &mut *app.st_test;
        let st_translate: *mut CtrlState = &mut *app.st_translate;
        let st_save: *mut CtrlState = &mut *app.st_save;
        let st_close: *mut CtrlState = &mut *app.st_close;
        app.btn_test = app.add_button(hwnd, "测试连接", lx, y, 96, 34, IDC_BTN_TEST, st_test);
        app.btn_translate =
            app.add_button(hwnd, "保存并翻译", 224, y, 116, 34, IDC_BTN_TRANSLATE, st_translate);
        app.btn_save = app.add_button(hwnd, "保存", 350, y, 78, 34, IDC_BTN_SAVE, st_save);
        app.btn_close = app.add_button(hwnd, "关闭", 438, y, 78, 34, IDC_BTN_CLOSE, st_close);

        enable_rounded_corners(hwnd);
        return 0;
    }

    let app_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SettingsApp;
    if app_ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let app = &mut *app_ptr;

    match msg {
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            let hdc = wp as HDC;
            let ctl = lp as HWND;
            SetBkColor(hdc, CLR_BG);
            SetTextColor(
                hdc,
                if ctl == app.lbl_test_status {
                    app.test_color
                } else {
                    CLR_TEXT
                },
            );
            return app.bg_brush.as_brush() as LRESULT;
        }
        WM_DRAWITEM => {
            let dis = &*(lp as *const DRAWITEMSTRUCT);
            if dis.CtlType == ODT_BUTTON {
                draw_rounded_button(
                    dis,
                    dis.CtlID as i32 == IDC_BTN_TRANSLATE,
                    app.btn_state_for_id(dis.CtlID as i32),
                    app.bg_brush.as_brush(),
                    app.font_ui.as_font(),
                    app.dpi,
                );
                return 1;
            }
        }
        WM_APP_TEST_DONE => {
            let res = *Box::from_raw(lp as *mut TestApiResult);
            app.testing = false;
            EnableWindow(app.btn_test, 1);
            SetWindowTextW(app.btn_test, to_wide("测试连接").as_ptr());
            InvalidateRect(app.btn_test, null(), 0);
            app.test_color = if res.ok { CLR_OK } else { CLR_ERR };
            SetWindowTextW(app.lbl_test_status, to_wide(&res.message).as_ptr());
            InvalidateRect(app.lbl_test_status, null(), 1);
            return 0;
        }
        WM_COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            let code = ((wp >> 16) & 0xFFFF) as u32;
            if id == IDC_CMB_LANG && code == CBN_SELCHANGE {
                app.update_custom_lang_enabled();
                return 0;
            }
            if id == IDC_BTN_TOGGLE_KEY && code == BN_CLICKED {
                app.key_visible = !app.key_visible;
                SendMessageW(
                    app.edt_api_key,
                    EM_SETPASSWORDCHAR,
                    if app.key_visible { 0 } else { '●' as WPARAM },
                    0,
                );
                SetWindowTextW(
                    app.btn_toggle_key,
                    to_wide(if app.key_visible { "隐藏" } else { "显示" }).as_ptr(),
                );
                InvalidateRect(app.edt_api_key, null(), 1);
                return 0;
            }
            if id == IDC_BTN_TEST && code == BN_CLICKED {
                if app.testing {
                    return 0;
                }
                let (base_url, api_key, model, reasoning, use_proxy) = app.read_api_fields();
                app.testing = true;
                app.test_color = CLR_TEXT_MUTED;
                EnableWindow(app.btn_test, 0);
                SetWindowTextW(app.btn_test, to_wide("测试中...").as_ptr());
                SetWindowTextW(
                    app.lbl_test_status,
                    to_wide("正在发送测试请求 (please answer success)...").as_ptr(),
                );
                InvalidateRect(app.btn_test, null(), 0);
                InvalidateRect(app.lbl_test_status, null(), 1);

                let hwnd_raw = hwnd as usize;
                let closing = app.closing.clone();
                thread::spawn(move || {
                    let result = match build_endpoint_url(&base_url) {
                        None => TestApiResult {
                            ok: false,
                            message: "failed（API Base URL 格式无效）".into(),
                        },
                        Some(endpoint) if api_key.is_empty() && !is_local_endpoint(&endpoint) => {
                            TestApiResult {
                                ok: false,
                                message: "failed（请先填写 API Key）".into(),
                            }
                        }
                        Some(endpoint) => {
                            let req_json = build_test_request_json(&model, &reasoning);
                            match chat_request(&endpoint, &api_key, use_proxy, &req_json, 0, 0, None)
                            {
                                Err(e) => TestApiResult {
                                    ok: false,
                                    message: format!("failed（{e}）"),
                                },
                                Ok(resp) => {
                                    let trimmed = clean_test_reply(&resp.content);
                                    if check_test_reply(&trimmed) {
                                        TestApiResult {
                                            ok: true,
                                            message: format!("连接成功（AI 回复：{trimmed}）"),
                                        }
                                    } else if !trimmed.is_empty() {
                                        TestApiResult {
                                            ok: false,
                                            message: format!("failed（AI 回复：{trimmed}）"),
                                        }
                                    } else {
                                        TestApiResult {
                                            ok: false,
                                            message: "failed（AI 无回复）".into(),
                                        }
                                    }
                                }
                            }
                        }
                    };
                    if !closing.load(Ordering::Relaxed) && IsWindow(hwnd_raw as HWND) != 0 {
                        let boxed = Box::into_raw(Box::new(result));
                        if PostMessageW(hwnd_raw as HWND, WM_APP_TEST_DONE, 0, boxed as LPARAM) == 0
                        {
                            let _ = Box::from_raw(boxed);
                        }
                    }
                });
                return 0;
            }
            if id == IDC_BTN_TRANSLATE && code == BN_CLICKED {
                app.collect_and_save();
                app.exit_code = 10;
                DestroyWindow(hwnd);
                return 0;
            }
            if id == IDC_BTN_SAVE && code == BN_CLICKED {
                app.collect_and_save();
                app.exit_code = 0;
                DestroyWindow(hwnd);
                return 0;
            }
            if (id == IDC_BTN_CLOSE && code == BN_CLICKED) || id == IDCANCEL {
                app.exit_code = 2;
                DestroyWindow(hwnd);
                return 0;
            }
        }
        WM_CLOSE => {
            app.exit_code = 2;
            DestroyWindow(hwnd);
            return 0;
        }
        WM_DESTROY => {
            app.closing.store(true, Ordering::Relaxed);
            PostQuitMessage(0);
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

pub fn run_gui(config_path: PathBuf, tracks_path: Option<&str>, owner_hwnd: HWND) -> i32 {
    enable_dpi_awareness();
    unsafe {
        let icc = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_STANDARD_CLASSES,
        };
        InitCommonControlsEx(&icc);
    }

    let cfg = AiSubConfig::load(&config_path);
    let tracks = tracks_path.map(load_tracks).unwrap_or_default();
    let init_dpi = query_window_dpi(owner_hwnd);

    let mut app = Box::new(SettingsApp {
        config_path,
        cfg,
        tracks,
        dpi: init_dpi,
        bg_brush: OwnedGdi::solid_brush(CLR_BG),
        font_ui: OwnedGdi::font(14, init_dpi),
        font_small: OwnedGdi::font(12, init_dpi),
        hwnd: null_mut(),
        cmb_track: null_mut(),
        cmb_lang: null_mut(),
        edt_custom_lang: null_mut(),
        cmb_style: null_mut(),
        edt_base_url: null_mut(),
        edt_api_key: null_mut(),
        btn_toggle_key: null_mut(),
        edt_model: null_mut(),
        cmb_thinking: null_mut(),
        chk_proxy: null_mut(),
        chk_save_next: null_mut(),
        chk_keep_ass: null_mut(),
        btn_translate: null_mut(),
        btn_save: null_mut(),
        btn_close: null_mut(),
        btn_test: null_mut(),
        lbl_test_status: null_mut(),
        st_translate: Box::default(),
        st_save: Box::default(),
        st_close: Box::default(),
        st_toggle: Box::default(),
        st_test: Box::default(),
        key_visible: false,
        testing: false,
        test_color: CLR_TEXT_MUTED,
        closing: Arc::new(AtomicBool::new(false)),
        exit_code: 2,
        selected_sid: 0,
    });

    unsafe {
        let hinst = GetModuleHandleW(null());
        let cls = to_wide("MpvHelperAiSubSettingsWnd");
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(wnd_proc);
        wc.hInstance = hinst;
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        wc.hbrBackground = app.bg_brush.as_brush();
        wc.lpszClassName = cls.as_ptr();
        RegisterClassExW(&wc);

        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU;
        let ex_style = if !owner_hwnd.is_null() {
            0
        } else {
            WS_EX_TOOLWINDOW
        };
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: dpi_scale(544, init_dpi),
            bottom: dpi_scale(544, init_dpi),
        };
        AdjustWindowRectEx(&mut rc, style, 0, ex_style);
        let win_w = rc.right - rc.left;
        let win_h = rc.bottom - rc.top;
        let (x, y) = calc_centered_pos(owner_hwnd, win_w, win_h).unwrap_or((100, 100));

        let app_ptr: *mut SettingsApp = &mut *app;
        let hwnd = CreateWindowExW(
            ex_style,
            cls.as_ptr(),
            to_wide("AI 字幕翻译设置").as_ptr(),
            style,
            x,
            y,
            win_w,
            win_h,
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
            if IsDialogMessageW(hwnd, &mut msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    if app.exit_code == 10 {
        write_stdout_utf8(&format!("TRANSLATE\t{}\n", app.selected_sid));
    }
    app.exit_code
}
