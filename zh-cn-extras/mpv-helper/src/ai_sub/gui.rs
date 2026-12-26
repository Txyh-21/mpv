//! Native Win32 HiDPI Fluent settings dialog for AI subtitle translation.
//!
//! Exit codes:
//!   10 + stdout "TRANSLATE\t<sid>\n" -> user clicked "保存并翻译"
//!   0                                -> user clicked "保存"
//!   2                                -> user clicked "关闭" / cancelled

use std::cell::{Cell, RefCell};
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
    FindWindowExW, GetMessageW, GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW,
    IsDialogMessageW, IsWindow, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassExW,
    SendMessageW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, SetWindowTextW,
    ShowWindow, TranslateMessage, UnregisterClassW, BM_GETCHECK, BM_SETCHECK, BN_CLICKED,
    BS_AUTOCHECKBOX, BS_OWNERDRAW, CBN_SELCHANGE, CBS_AUTOHSCROLL, CBS_DROPDOWN, CBS_DROPDOWNLIST,
    CB_ADDSTRING, CB_GETCURSEL, CB_RESETCONTENT, CB_SETCURSEL, EN_KILLFOCUS, EN_SETFOCUS,
    ES_AUTOHSCROLL, ES_AUTOVSCROLL, ES_MULTILINE, ES_PASSWORD, ES_WANTRETURN, GWLP_USERDATA,
    IDCANCEL, IDC_ARROW, MSG, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SW_HIDE, SW_SHOW, WM_APP,
    WM_CLOSE, WM_COMMAND, WM_CREATE, WM_CTLCOLORBTN, WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC,
    WM_DESTROY, WM_DRAWITEM, WM_NCDESTROY, WM_SETFONT, WNDCLASSEXW, WS_CAPTION, WS_CHILD,
    WS_EX_CLIENTEDGE, WS_EX_TOOLWINDOW, WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
    WS_VSCROLL,
};

use crate::win32::ui::{
    attach_hover_subclass, draw_rounded_button, CtrlState, OwnedGdi, CLR_BG, CLR_ERR, CLR_OK,
    CLR_SEC_BG, CLR_SEC_TEXT_DIS, CLR_TEXT, CLR_TEXT_MUTED,
};
use crate::win32::{
    calc_centered_pos, dpi_scale, enable_dpi_awareness, enable_rounded_corners, from_wide_slice,
    query_window_dpi, to_wide, write_stdout_utf8,
};

use super::config::{build_endpoint_url, is_local_endpoint, AiSubConfig, ApiProfile};
use super::http::chat_request;
use super::openai::{build_test_request_json, check_test_reply, clean_test_reply};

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
const IDC_CMB_PROFILE: i32 = 2018;
const IDC_BTN_SAVE_PROFILE: i32 = 2019;
const IDC_BTN_DEL_PROFILE: i32 = 2020;
const IDC_EDT_GLOSSARY: i32 = 2021;
const IDC_BTN_CLEAR_CACHE: i32 = 2022;

const WM_APP_TEST_DONE: u32 = WM_APP + 10;

const GLOSSARY_PLACEHOLDER: &str =
    "示例（每行一条，留空则不启用）：\r\nFrieren = 芙莉莲\r\nHimmel = 辛美尔\r\n译文口语化自然，保留日文敬称";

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

struct SettingsFonts {
    ui: OwnedGdi,
    small: OwnedGdi,
}

/// Accessed exclusively via `&SettingsApp` + interior mutability so synchronous re-entrant Win32
/// calls (`CreateWindowExW`, `SendMessageW`, `DestroyWindow`, etc.) never create overlapping `&mut`.
struct SettingsApp {
    config_path: PathBuf,
    cfg: RefCell<AiSubConfig>,
    tracks: Vec<TrackItem>,

    dpi: Cell<u32>,
    bg_brush: OwnedGdi,
    edit_bg_brush: OwnedGdi,
    fonts: RefCell<SettingsFonts>,

    hwnd: Cell<HWND>,
    cmb_track: Cell<HWND>,
    cmb_lang: Cell<HWND>,
    edt_custom_lang: Cell<HWND>,
    cmb_style: Cell<HWND>,
    cmb_profile: Cell<HWND>,
    btn_save_profile: Cell<HWND>,
    btn_del_profile: Cell<HWND>,
    edt_base_url: Cell<HWND>,
    edt_api_key: Cell<HWND>,
    btn_toggle_key: Cell<HWND>,
    edt_model: Cell<HWND>,
    cmb_thinking: Cell<HWND>,
    edt_glossary: Cell<HWND>,
    chk_proxy: Cell<HWND>,
    chk_save_next: Cell<HWND>,
    chk_keep_ass: Cell<HWND>,
    btn_translate: Cell<HWND>,
    btn_save: Cell<HWND>,
    btn_close: Cell<HWND>,
    btn_test: Cell<HWND>,
    btn_clear_cache: Cell<HWND>,
    lbl_test_status: Cell<HWND>,

    st_translate: CtrlState,
    st_save: CtrlState,
    st_close: CtrlState,
    st_toggle: CtrlState,
    st_test: CtrlState,
    st_save_profile: CtrlState,
    st_del_profile: CtrlState,
    st_clear_cache: CtrlState,

    key_visible: Cell<bool>,
    glossary_placeholder: Cell<bool>,
    testing: Cell<bool>,
    test_color: Cell<COLORREF>,
    closing: Arc<AtomicBool>,
    exit_code: Cell<i32>,
    selected_sid: Cell<i32>,
}

impl SettingsApp {
    fn scale(&self, px: i32) -> i32 {
        dpi_scale(px, self.dpi.get())
    }

    fn font_ui(&self) -> windows_sys::Win32::Graphics::Gdi::HFONT {
        self.fonts.borrow().ui.as_font()
    }

    fn font_small(&self) -> windows_sys::Win32::Graphics::Gdi::HFONT {
        self.fonts.borrow().small.as_font()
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
        let font = if small { self.font_small() } else { self.font_ui() };
        SendMessageW(hw, WM_SETFONT, font as WPARAM, 1);
        hw
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn add_button(
        &self,
        parent: HWND,
        text: &str,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        id: i32,
        st: *const CtrlState,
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

    #[allow(clippy::too_many_arguments)]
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
        SendMessageW(hw, WM_SETFONT, self.font_ui() as WPARAM, 1);
        SendMessageW(hw, BM_SETCHECK, if checked { 1 } else { 0 }, 0);
        hw
    }

    unsafe fn update_custom_lang_enabled(&self) {
        let cmb_lang = self.cmb_lang.get();
        let edt_custom_lang = self.edt_custom_lang.get();
        let sel = SendMessageW(cmb_lang, CB_GETCURSEL, 0, 0) as usize;
        let is_custom = sel == PRESET_LANGS.len() - 1;
        SetWindowPos(
            cmb_lang,
            null_mut(),
            0,
            0,
            self.scale(if is_custom { 170 } else { 372 }),
            self.scale(260),
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        EnableWindow(edt_custom_lang, is_custom as i32);
        ShowWindow(edt_custom_lang, if is_custom { SW_SHOW } else { SW_HIDE });
    }

    unsafe fn set_status(&self, text: &str, color: COLORREF) {
        self.test_color.set(color);
        let lbl = self.lbl_test_status.get();
        if !lbl.is_null() {
            SetWindowTextW(lbl, to_wide(text).as_ptr());
            InvalidateRect(lbl, null(), 1);
        }
    }

    unsafe fn populate_profiles(&self, select_name: &str) {
        let cmb = self.cmb_profile.get();
        if cmb.is_null() {
            return;
        }
        SendMessageW(cmb, CB_RESETCONTENT, 0, 0);
        let profiles = self.cfg.borrow().profiles.clone();
        let mut sel_idx: Option<usize> = None;
        for (idx, prof) in profiles.iter().enumerate() {
            SendMessageW(cmb, CB_ADDSTRING, 0, to_wide(&prof.name).as_ptr() as LPARAM);
            if !select_name.is_empty() && prof.name == select_name {
                sel_idx = Some(idx);
            }
        }
        if let Some(i) = sel_idx {
            SendMessageW(cmb, CB_SETCURSEL, i, 0);
        } else {
            SetWindowTextW(cmb, to_wide("").as_ptr());
        }
    }

    unsafe fn apply_profile_to_ui(&self, prof: &ApiProfile) {
        SetWindowTextW(self.edt_base_url.get(), to_wide(&prof.api_base_url).as_ptr());
        SetWindowTextW(self.edt_api_key.get(), to_wide(&prof.api_key).as_ptr());
        SetWindowTextW(self.edt_model.get(), to_wide(&prof.model).as_ptr());
        let mut sel_think = 0usize;
        for (idx, &(_, val)) in THINKING_OPTIONS.iter().enumerate() {
            if prof.reasoning_effort == val || (idx == 1 && prof.reasoning_effort == "off") {
                sel_think = idx;
            }
        }
        SendMessageW(self.cmb_thinking.get(), CB_SETCURSEL, sel_think, 0);
        SendMessageW(
            self.chk_proxy.get(),
            BM_SETCHECK,
            if prof.use_proxy { 1 } else { 0 },
            0,
        );
    }

    unsafe fn read_api_fields(&self) -> (String, String, String, String, bool) {
        let mut base_url = get_edit_string(self.edt_base_url.get());
        if base_url.is_empty() {
            base_url = "https://api.openai.com/v1".into();
        }
        let api_key = get_edit_string(self.edt_api_key.get());
        let mut model = get_edit_string(self.edt_model.get());
        if model.is_empty() {
            model = "gpt-4o-mini".into();
        }
        let think_idx = SendMessageW(self.cmb_thinking.get(), CB_GETCURSEL, 0, 0) as usize;
        let reasoning = THINKING_OPTIONS
            .get(think_idx)
            .map(|o| o.1)
            .unwrap_or("auto")
            .to_string();
        let use_proxy = SendMessageW(self.chk_proxy.get(), BM_GETCHECK, 0, 0) == 1;
        (base_url, api_key, model, reasoning, use_proxy)
    }

    unsafe fn collect_and_save(&self) {
        let lang_idx = SendMessageW(self.cmb_lang.get(), CB_GETCURSEL, 0, 0) as usize;
        let custom_lang = get_edit_string(self.edt_custom_lang.get());
        let style_idx = SendMessageW(self.cmb_style.get(), CB_GETCURSEL, 0, 0);
        let profile_text = get_edit_string(self.cmb_profile.get());
        let (base_url, api_key, model, reasoning, use_proxy) = self.read_api_fields();
        let glossary = if self.glossary_placeholder.get() {
            String::new()
        } else {
            get_edit_string_multiline(self.edt_glossary.get())
        };
        let save_next = SendMessageW(self.chk_save_next.get(), BM_GETCHECK, 0, 0) == 1;
        let keep_ass = SendMessageW(self.chk_keep_ass.get(), BM_GETCHECK, 0, 0) == 1;
        let trk_idx = SendMessageW(self.cmb_track.get(), CB_GETCURSEL, 0, 0) as isize;

        self.selected_sid.set(
            if trk_idx > 0 && (trk_idx as usize) <= self.tracks.len() {
                self.tracks[(trk_idx - 1) as usize].id
            } else {
                0
            },
        );

        let mut cfg = self.cfg.borrow_mut();
        if let Some(&lang) = PRESET_LANGS.get(lang_idx) {
            cfg.target_lang = lang.to_string();
        }
        cfg.custom_lang = custom_lang;
        cfg.output_mode = if style_idx == 1 {
            "bilingual".into()
        } else {
            "pure".into()
        };
        if profile_text.is_empty() {
            cfg.active_profile.clear();
        } else if cfg.profiles.iter().any(|p| p.name == profile_text) {
            cfg.active_profile = profile_text;
        }
        cfg.api_base_url = base_url;
        cfg.api_key = api_key;
        cfg.model = model;
        cfg.reasoning_effort = reasoning;
        cfg.use_proxy = use_proxy;
        cfg.glossary = glossary;
        cfg.save_next_to_video = save_next;
        cfg.preserve_ass_styles = keep_ass;

        let _ = cfg.save(&self.config_path);
    }

    fn btn_state_for_id(&self, id: i32) -> Option<&CtrlState> {
        match id {
            IDC_BTN_TRANSLATE => Some(&self.st_translate),
            IDC_BTN_SAVE => Some(&self.st_save),
            IDC_BTN_CLOSE => Some(&self.st_close),
            IDC_BTN_TOGGLE_KEY => Some(&self.st_toggle),
            IDC_BTN_TEST => Some(&self.st_test),
            IDC_BTN_SAVE_PROFILE => Some(&self.st_save_profile),
            IDC_BTN_DEL_PROFILE => Some(&self.st_del_profile),
            IDC_BTN_CLEAR_CACHE => Some(&self.st_clear_cache),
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

unsafe fn get_edit_string_multiline(hwnd: HWND) -> String {
    let len = GetWindowTextLengthW(hwnd);
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (len + 1) as usize];
    GetWindowTextW(hwnd, buf.as_mut_ptr(), len + 1);
    from_wide_slice(&buf)
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .trim()
        .to_string()
}

fn to_crlf(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\n', "\r\n")
}

fn clear_ai_sub_cache() -> usize {
    let cache_dir = std::env::temp_dir().join("mpv-ai-sub-cache");
    let Ok(entries) = fs::read_dir(&cache_dir) else {
        return 0;
    };
    let mut count = 0usize;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file() && fs::remove_file(&p).is_ok() {
            count += 1;
        }
    }
    count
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
        let app_ptr = (*cs).lpCreateParams as *const SettingsApp;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, app_ptr as isize);
        let app = &*app_ptr;
        app.hwnd.set(hwnd);
        let dpi = query_window_dpi(hwnd);
        app.dpi.set(dpi);
        *app.fonts.borrow_mut() = SettingsFonts {
            ui: OwnedGdi::font(14, dpi),
            small: OwnedGdi::font(12, dpi),
        };
        let cfg_snapshot = app.cfg.borrow().clone();
        let f_ui = app.font_ui();
        let f_small = app.font_small();

        let hinst = GetModuleHandleW(null());
        let cmb_cls = to_wide("COMBOBOX");
        let edt_cls = to_wide("EDIT");
        let empty = to_wide("");

        let (lx, lw, rx, rw) = (24, 112, 144, 372);
        let mut y = 20;
        let row = 38;

        // Row 1: Source subtitle track
        app.add_label(hwnd, "待翻译字幕", lx, y + 4, lw, 22, false);
        let cmb_track = CreateWindowExW(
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
        app.cmb_track.set(cmb_track);
        SendMessageW(cmb_track, WM_SETFONT, f_ui as WPARAM, 1);
        SendMessageW(
            cmb_track,
            CB_ADDSTRING,
            0,
            to_wide("自动（当前选中字幕）").as_ptr() as LPARAM,
        );
        for t in &app.tracks {
            SendMessageW(cmb_track, CB_ADDSTRING, 0, to_wide(&t.label).as_ptr() as LPARAM);
        }
        SendMessageW(cmb_track, CB_SETCURSEL, 0, 0);
        y += row;

        // Row 2: Target language + custom edit
        app.add_label(hwnd, "目标语言", lx, y + 4, lw, 22, false);
        let cmb_lang = CreateWindowExW(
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
        app.cmb_lang.set(cmb_lang);
        SendMessageW(cmb_lang, WM_SETFONT, f_ui as WPARAM, 1);
        let mut sel_lang = 0usize;
        for (idx, &lang) in PRESET_LANGS.iter().enumerate() {
            SendMessageW(cmb_lang, CB_ADDSTRING, 0, to_wide(lang).as_ptr() as LPARAM);
            if cfg_snapshot.target_lang == lang {
                sel_lang = idx;
            }
        }
        SendMessageW(cmb_lang, CB_SETCURSEL, sel_lang, 0);

        let edt_custom_lang = CreateWindowExW(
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
        app.edt_custom_lang.set(edt_custom_lang);
        SendMessageW(edt_custom_lang, WM_SETFONT, f_ui as WPARAM, 1);
        SendMessageW(
            edt_custom_lang,
            EM_SETCUEBANNER,
            1,
            to_wide("自定义目标语言名称").as_ptr() as LPARAM,
        );
        SetWindowTextW(edt_custom_lang, to_wide(&cfg_snapshot.custom_lang).as_ptr());
        app.update_custom_lang_enabled();
        y += row;

        // Row 3: Output style
        app.add_label(hwnd, "输出样式", lx, y + 4, lw, 22, false);
        let cmb_style = CreateWindowExW(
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
        app.cmb_style.set(cmb_style);
        SendMessageW(cmb_style, WM_SETFONT, f_ui as WPARAM, 1);
        SendMessageW(cmb_style, CB_ADDSTRING, 0, to_wide("仅译文（默认）").as_ptr() as LPARAM);
        SendMessageW(
            cmb_style,
            CB_ADDSTRING,
            0,
            to_wide("双语（译文 + 原文）").as_ptr() as LPARAM,
        );
        SendMessageW(
            cmb_style,
            CB_SETCURSEL,
            if cfg_snapshot.is_bilingual() { 1 } else { 0 },
            0,
        );
        y += row + 6;

        // Row 4: User-defined custom API profiles (strictly empty by default; zero built-in presets)
        app.add_label(hwnd, "配置方案", lx, y + 4, lw, 22, false);
        let cmb_profile = CreateWindowExW(
            0,
            cmb_cls.as_ptr(),
            null(),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | CBS_DROPDOWN as u32
                | CBS_AUTOHSCROLL as u32
                | WS_VSCROLL,
            app.scale(rx),
            app.scale(y),
            app.scale(220),
            app.scale(220),
            hwnd,
            IDC_CMB_PROFILE as isize as _,
            hinst,
            null(),
        );
        app.cmb_profile.set(cmb_profile);
        SendMessageW(cmb_profile, WM_SETFONT, f_ui as WPARAM, 1);
        let cmb_edit = FindWindowExW(cmb_profile, null_mut(), edt_cls.as_ptr(), null());
        if !cmb_edit.is_null() {
            SendMessageW(
                cmb_edit,
                EM_SETCUEBANNER,
                1,
                to_wide("输入自定义方案名（可选）").as_ptr() as LPARAM,
            );
        }
        app.populate_profiles(&cfg_snapshot.active_profile);

        app.btn_save_profile.set(app.add_button(
            hwnd,
            "保存方案",
            rx + 228,
            y,
            72,
            28,
            IDC_BTN_SAVE_PROFILE,
            &app.st_save_profile as *const CtrlState,
        ));
        app.btn_del_profile.set(app.add_button(
            hwnd,
            "删除",
            rx + 308,
            y,
            64,
            28,
            IDC_BTN_DEL_PROFILE,
            &app.st_del_profile as *const CtrlState,
        ));
        y += row;

        // Row 5: API Base URL
        app.add_label(hwnd, "API Base URL", lx, y + 4, lw, 22, false);
        let edt_base_url = CreateWindowExW(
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
        app.edt_base_url.set(edt_base_url);
        SendMessageW(edt_base_url, WM_SETFONT, f_ui as WPARAM, 1);
        SetWindowTextW(edt_base_url, to_wide(&cfg_snapshot.api_base_url).as_ptr());
        y += row;

        // Row 6: API Key + Show/Hide
        app.add_label(hwnd, "API Key", lx, y + 4, lw, 22, false);
        let edt_api_key = CreateWindowExW(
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
        app.edt_api_key.set(edt_api_key);
        SendMessageW(edt_api_key, WM_SETFONT, f_ui as WPARAM, 1);
        SendMessageW(edt_api_key, EM_SETPASSWORDCHAR, '●' as WPARAM, 0);
        SetWindowTextW(edt_api_key, to_wide(&cfg_snapshot.api_key).as_ptr());

        let btn_toggle_key = app.add_button(
            hwnd,
            "显示",
            rx + rw - 64,
            y,
            64,
            28,
            IDC_BTN_TOGGLE_KEY,
            &app.st_toggle as *const CtrlState,
        );
        app.btn_toggle_key.set(btn_toggle_key);
        y += row;

        // Row 7: Model
        app.add_label(hwnd, "模型 (Model)", lx, y + 4, lw, 22, false);
        let edt_model = CreateWindowExW(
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
        app.edt_model.set(edt_model);
        SendMessageW(edt_model, WM_SETFONT, f_ui as WPARAM, 1);
        SetWindowTextW(edt_model, to_wide(&cfg_snapshot.model).as_ptr());
        y += row;

        // Row 8: Thinking Effort
        app.add_label(hwnd, "思考强度", lx, y + 4, lw, 22, false);
        let cmb_thinking = CreateWindowExW(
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
        app.cmb_thinking.set(cmb_thinking);
        SendMessageW(cmb_thinking, WM_SETFONT, f_ui as WPARAM, 1);
        let mut sel_think = 0usize;
        for (idx, &(label, val)) in THINKING_OPTIONS.iter().enumerate() {
            SendMessageW(cmb_thinking, CB_ADDSTRING, 0, to_wide(label).as_ptr() as LPARAM);
            if cfg_snapshot.reasoning_effort == val
                || (idx == 1 && cfg_snapshot.reasoning_effort == "off")
            {
                sel_think = idx;
            }
        }
        SendMessageW(cmb_thinking, CB_SETCURSEL, sel_think, 0);
        y += row;

        // Row 9: Custom Glossary / Extra Instructions
        app.add_label(hwnd, "自定义术语", lx, y + 4, lw, 20, false);
        app.add_label(hwnd, "每行一条（可选）", lx, y + 26, lw, 18, true);
        let edt_glossary = CreateWindowExW(
            WS_EX_CLIENTEDGE,
            edt_cls.as_ptr(),
            empty.as_ptr(),
            WS_CHILD
                | WS_VISIBLE
                | WS_TABSTOP
                | WS_VSCROLL
                | ES_MULTILINE as u32
                | ES_AUTOVSCROLL as u32
                | ES_WANTRETURN as u32,
            app.scale(rx),
            app.scale(y),
            app.scale(rw),
            app.scale(62),
            hwnd,
            IDC_EDT_GLOSSARY as isize as _,
            hinst,
            null(),
        );
        app.edt_glossary.set(edt_glossary);
        SendMessageW(edt_glossary, WM_SETFONT, f_small as WPARAM, 1);
        if cfg_snapshot.glossary.trim().is_empty() {
            app.glossary_placeholder.set(true);
            SetWindowTextW(edt_glossary, to_wide(GLOSSARY_PLACEHOLDER).as_ptr());
        } else {
            app.glossary_placeholder.set(false);
            SetWindowTextW(edt_glossary, to_wide(&to_crlf(&cfg_snapshot.glossary)).as_ptr());
        }
        y += 70;

        // Checkboxes
        app.chk_proxy.set(app.add_checkbox(
            hwnd,
            "启用系统代理（读取 Windows 系统代理）",
            rx,
            y,
            rw,
            IDC_CHK_PROXY,
            cfg_snapshot.use_proxy,
        ));
        y += 30;
        app.chk_save_next.set(app.add_checkbox(
            hwnd,
            "保存到视频同目录（默认保存至临时缓存目录）",
            rx,
            y,
            rw,
            IDC_CHK_SAVE_NEXT,
            cfg_snapshot.save_next_to_video,
        ));
        y += 30;
        app.chk_keep_ass.set(app.add_checkbox(
            hwnd,
            "保留原 ASS 样式与位置标签",
            rx,
            y,
            rw,
            IDC_CHK_KEEP_ASS,
            cfg_snapshot.preserve_ass_styles,
        ));
        y += 34;

        // Hint
        app.add_label(
            hwnd,
            "说明：简繁中文互转使用本地 OpenCC 词库，不消耗 API；自定义方案与选项全局记忆。",
            lx,
            y,
            492,
            20,
            true,
        );
        y += 24;

        // API Test / Action status label
        let lbl_test_status = CreateWindowExW(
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
        app.lbl_test_status.set(lbl_test_status);
        SendMessageW(lbl_test_status, WM_SETFONT, f_small as WPARAM, 1);
        y += 30;

        // Bottom buttons
        app.btn_test.set(app.add_button(
            hwnd,
            "测试连接",
            lx,
            y,
            82,
            34,
            IDC_BTN_TEST,
            &app.st_test as *const CtrlState,
        ));
        app.btn_clear_cache.set(app.add_button(
            hwnd,
            "清理缓存",
            lx + 90,
            y,
            82,
            34,
            IDC_BTN_CLEAR_CACHE,
            &app.st_clear_cache as *const CtrlState,
        ));
        app.btn_translate.set(app.add_button(
            hwnd,
            "保存并翻译",
            236,
            y,
            110,
            34,
            IDC_BTN_TRANSLATE,
            &app.st_translate as *const CtrlState,
        ));
        app.btn_save.set(app.add_button(
            hwnd,
            "保存",
            354,
            y,
            76,
            34,
            IDC_BTN_SAVE,
            &app.st_save as *const CtrlState,
        ));
        app.btn_close.set(app.add_button(
            hwnd,
            "关闭",
            438,
            y,
            78,
            34,
            IDC_BTN_CLOSE,
            &app.st_close as *const CtrlState,
        ));

        enable_rounded_corners(hwnd);
        return 0;
    }

    let app_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const SettingsApp;
    if app_ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let app = &*app_ptr;

    match msg {
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            let hdc = wp as HDC;
            let ctl = lp as HWND;
            SetBkColor(hdc, CLR_BG);
            SetTextColor(
                hdc,
                if ctl == app.lbl_test_status.get() {
                    app.test_color.get()
                } else {
                    CLR_TEXT
                },
            );
            return app.bg_brush.as_brush() as LRESULT;
        }
        WM_CTLCOLOREDIT => {
            let ctl = lp as HWND;
            if ctl == app.edt_glossary.get() && app.glossary_placeholder.get() {
                let hdc = wp as HDC;
                SetBkColor(hdc, CLR_SEC_BG);
                SetTextColor(hdc, CLR_SEC_TEXT_DIS);
                return app.edit_bg_brush.as_brush() as LRESULT;
            }
        }
        WM_DRAWITEM => {
            let dis = &*(lp as *const DRAWITEMSTRUCT);
            if dis.CtlType == ODT_BUTTON {
                draw_rounded_button(
                    dis,
                    dis.CtlID as i32 == IDC_BTN_TRANSLATE,
                    app.btn_state_for_id(dis.CtlID as i32),
                    app.bg_brush.as_brush(),
                    app.font_ui(),
                    app.dpi.get(),
                );
                return 1;
            }
        }
        WM_APP_TEST_DONE => {
            if lp == 0 {
                return 0;
            }
            let res = *Box::from_raw(lp as *mut TestApiResult);
            app.testing.set(false);
            let btn_test = app.btn_test.get();
            EnableWindow(btn_test, 1);
            SetWindowTextW(btn_test, to_wide("测试连接").as_ptr());
            InvalidateRect(btn_test, null(), 0);
            app.set_status(&res.message, if res.ok { CLR_OK } else { CLR_ERR });
            return 0;
        }
        WM_COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            let code = ((wp >> 16) & 0xFFFF) as u32;
            if id == IDC_EDT_GLOSSARY && code == EN_SETFOCUS {
                if app.glossary_placeholder.get() {
                    app.glossary_placeholder.set(false);
                    let edt = app.edt_glossary.get();
                    SetWindowTextW(edt, to_wide("").as_ptr());
                    InvalidateRect(edt, null(), 1);
                }
                return 0;
            }
            if id == IDC_EDT_GLOSSARY && code == EN_KILLFOCUS {
                let edt = app.edt_glossary.get();
                if get_edit_string_multiline(edt).is_empty() {
                    app.glossary_placeholder.set(true);
                    SetWindowTextW(edt, to_wide(GLOSSARY_PLACEHOLDER).as_ptr());
                    InvalidateRect(edt, null(), 1);
                }
                return 0;
            }
            if id == IDC_CMB_LANG && code == CBN_SELCHANGE {
                app.update_custom_lang_enabled();
                return 0;
            }
            if id == IDC_CMB_PROFILE && code == CBN_SELCHANGE {
                let idx = SendMessageW(app.cmb_profile.get(), CB_GETCURSEL, 0, 0) as isize;
                let selected = if idx >= 0 {
                    app.cfg.borrow().profiles.get(idx as usize).cloned()
                } else {
                    None
                };
                if let Some(prof) = selected {
                    app.apply_profile_to_ui(&prof);
                    app.cfg.borrow_mut().active_profile = prof.name.clone();
                    app.set_status(&format!("已加载方案：{}", prof.name), CLR_OK);
                }
                return 0;
            }
            if id == IDC_BTN_SAVE_PROFILE && code == BN_CLICKED {
                let name = get_edit_string(app.cmb_profile.get());
                if name.is_empty() {
                    app.set_status("请先在「配置方案」框中输入自定义方案名称", CLR_ERR);
                    return 0;
                }
                let (base_url, api_key, model, reasoning, use_proxy) = app.read_api_fields();
                let saved = {
                    let mut cfg = app.cfg.borrow_mut();
                    let ok = cfg.upsert_profile(ApiProfile {
                        name: name.clone(),
                        api_base_url: base_url.clone(),
                        api_key: api_key.clone(),
                        model: model.clone(),
                        reasoning_effort: reasoning.clone(),
                        use_proxy,
                    });
                    if ok {
                        cfg.api_base_url = base_url;
                        cfg.api_key = api_key;
                        cfg.model = model;
                        cfg.reasoning_effort = reasoning;
                        cfg.use_proxy = use_proxy;
                        let _ = cfg.save(&app.config_path);
                    }
                    ok
                };
                if saved {
                    app.populate_profiles(&name);
                    app.set_status(&format!("已保存自定义方案：{name}"), CLR_OK);
                }
                return 0;
            }
            if id == IDC_BTN_DEL_PROFILE && code == BN_CLICKED {
                let name = get_edit_string(app.cmb_profile.get());
                if name.is_empty() {
                    app.set_status("请先选择或输入要删除的方案名称", CLR_ERR);
                    return 0;
                }
                let deleted = {
                    let mut cfg = app.cfg.borrow_mut();
                    let ok = cfg.delete_profile(&name);
                    if ok {
                        let _ = cfg.save(&app.config_path);
                    }
                    ok
                };
                if deleted {
                    app.populate_profiles("");
                    app.set_status(&format!("已删除方案：{name}"), CLR_OK);
                } else {
                    app.set_status(&format!("未找到方案：{name}"), CLR_ERR);
                }
                return 0;
            }
            if id == IDC_BTN_CLEAR_CACHE && code == BN_CLICKED {
                let removed = clear_ai_sub_cache();
                if removed > 0 {
                    app.set_status(&format!("已清理 {removed} 个 AI 字幕缓存文件"), CLR_OK);
                } else {
                    app.set_status("当前没有可清理的 AI 字幕缓存", CLR_TEXT_MUTED);
                }
                return 0;
            }
            if id == IDC_BTN_TOGGLE_KEY && code == BN_CLICKED {
                let next_vis = !app.key_visible.get();
                app.key_visible.set(next_vis);
                let edt_api_key = app.edt_api_key.get();
                SendMessageW(
                    edt_api_key,
                    EM_SETPASSWORDCHAR,
                    if next_vis { 0 } else { '●' as WPARAM },
                    0,
                );
                SetWindowTextW(
                    app.btn_toggle_key.get(),
                    to_wide(if next_vis { "隐藏" } else { "显示" }).as_ptr(),
                );
                InvalidateRect(edt_api_key, null(), 1);
                return 0;
            }
            if id == IDC_BTN_TEST && code == BN_CLICKED {
                if app.testing.get() {
                    return 0;
                }
                let (base_url, api_key, model, reasoning, use_proxy) = app.read_api_fields();
                app.testing.set(true);
                let btn_test = app.btn_test.get();
                EnableWindow(btn_test, 0);
                SetWindowTextW(btn_test, to_wide("测试中...").as_ptr());
                InvalidateRect(btn_test, null(), 0);
                app.set_status("正在发送测试请求 (please answer success)...", CLR_TEXT_MUTED);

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
                    if !closing.load(Ordering::Acquire) && IsWindow(hwnd_raw as HWND) != 0 {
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
                app.exit_code.set(10);
                app.closing.store(true, Ordering::Release);
                DestroyWindow(hwnd);
                return 0;
            }
            if id == IDC_BTN_SAVE && code == BN_CLICKED {
                app.collect_and_save();
                app.exit_code.set(0);
                app.closing.store(true, Ordering::Release);
                DestroyWindow(hwnd);
                return 0;
            }
            if (id == IDC_BTN_CLOSE && code == BN_CLICKED) || id == IDCANCEL {
                app.exit_code.set(2);
                app.closing.store(true, Ordering::Release);
                DestroyWindow(hwnd);
                return 0;
            }
        }
        WM_CLOSE => {
            app.exit_code.set(2);
            app.closing.store(true, Ordering::Release);
            DestroyWindow(hwnd);
            return 0;
        }
        WM_DESTROY => {
            app.closing.store(true, Ordering::Release);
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

    let app_ptr = Box::into_raw(Box::new(SettingsApp {
        config_path,
        cfg: RefCell::new(cfg),
        tracks,
        dpi: Cell::new(init_dpi),
        bg_brush: OwnedGdi::solid_brush(CLR_BG),
        edit_bg_brush: OwnedGdi::solid_brush(CLR_SEC_BG),
        fonts: RefCell::new(SettingsFonts {
            ui: OwnedGdi::font(14, init_dpi),
            small: OwnedGdi::font(12, init_dpi),
        }),
        hwnd: Cell::new(null_mut()),
        cmb_track: Cell::new(null_mut()),
        cmb_lang: Cell::new(null_mut()),
        edt_custom_lang: Cell::new(null_mut()),
        cmb_style: Cell::new(null_mut()),
        cmb_profile: Cell::new(null_mut()),
        btn_save_profile: Cell::new(null_mut()),
        btn_del_profile: Cell::new(null_mut()),
        edt_base_url: Cell::new(null_mut()),
        edt_api_key: Cell::new(null_mut()),
        btn_toggle_key: Cell::new(null_mut()),
        edt_model: Cell::new(null_mut()),
        cmb_thinking: Cell::new(null_mut()),
        edt_glossary: Cell::new(null_mut()),
        chk_proxy: Cell::new(null_mut()),
        chk_save_next: Cell::new(null_mut()),
        chk_keep_ass: Cell::new(null_mut()),
        btn_translate: Cell::new(null_mut()),
        btn_save: Cell::new(null_mut()),
        btn_close: Cell::new(null_mut()),
        btn_test: Cell::new(null_mut()),
        btn_clear_cache: Cell::new(null_mut()),
        lbl_test_status: Cell::new(null_mut()),
        st_translate: CtrlState::default(),
        st_save: CtrlState::default(),
        st_close: CtrlState::default(),
        st_toggle: CtrlState::default(),
        st_test: CtrlState::default(),
        st_save_profile: CtrlState::default(),
        st_del_profile: CtrlState::default(),
        st_clear_cache: CtrlState::default(),
        key_visible: Cell::new(false),
        glossary_placeholder: Cell::new(false),
        testing: Cell::new(false),
        test_color: Cell::new(CLR_TEXT_MUTED),
        closing: Arc::new(AtomicBool::new(false)),
        exit_code: Cell::new(2),
        selected_sid: Cell::new(0),
    }));

    let (exit_code, selected_sid) = unsafe {
        let hinst = GetModuleHandleW(null());
        let cls = to_wide("MpvHelperAiSubSettingsWnd");
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(wnd_proc);
        wc.hInstance = hinst;
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        wc.hbrBackground = (*app_ptr).bg_brush.as_brush();
        wc.lpszClassName = cls.as_ptr();
        if RegisterClassExW(&wc) == 0 {
            drop(Box::from_raw(app_ptr));
            return 1;
        }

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
            bottom: dpi_scale(608, init_dpi),
        };
        AdjustWindowRectEx(&mut rc, style, 0, ex_style);
        let win_w = rc.right - rc.left;
        let win_h = rc.bottom - rc.top;
        let (x, y) = calc_centered_pos(owner_hwnd, win_w, win_h).unwrap_or((100, 100));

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
            UnregisterClassW(cls.as_ptr(), hinst);
            drop(Box::from_raw(app_ptr));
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
        UnregisterClassW(cls.as_ptr(), hinst);
        let app = Box::from_raw(app_ptr);
        (app.exit_code.get(), app.selected_sid.get())
    };

    if exit_code == 10 {
        write_stdout_utf8(&format!("TRANSLATE\t{selected_sid}\n"));
    }
    exit_code
}
