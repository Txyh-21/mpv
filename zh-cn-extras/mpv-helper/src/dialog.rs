//! Native Win32 file/folder picker (Vista+ IFileOpenDialog with pre-Vista fallback).
//!
//! Usage:
//!   mpv-helper.exe dialog files  [initial_dir] [--owner-hwnd <hwnd>]
//!   mpv-helper.exe dialog folder [initial_dir] [--owner-hwnd <hwnd>]
//!
//! Outputs selected UTF-8 paths one per line to stdout.

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::path::Path;
    use std::ptr::{null, null_mut};

    use windows_sys::core::GUID;
    use windows_sys::Win32::Foundation::{ERROR_CANCELLED, HWND, LPARAM, MAX_PATH, POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MonitorFromRect, MONITORINFO, MONITOR_DEFAULTTONEAREST,
        MONITOR_DEFAULTTOPRIMARY,
    };
    use windows_sys::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Controls::Dialogs::{
        CommDlgExtendedError, GetOpenFileNameW, OFN_ALLOWMULTISELECT, OFN_EXPLORER,
        OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };
    use windows_sys::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows_sys::Win32::UI::Shell::{
        SHBrowseForFolderW, SHCreateItemFromParsingName, SHGetPathFromIDListW, BFFM_INITIALIZED,
        BFFM_SETSELECTIONW, BIF_EDITBOX, BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, BROWSEINFOW,
        FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR,
        FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, GetForegroundWindow,
        GetWindowRect, IsIconic, RegisterClassExW, SendMessageW, SetForegroundWindow,
        SetLayeredWindowAttributes, SetWindowPos, HWND_TOPMOST, LWA_ALPHA, SWP_NOSIZE,
        SWP_SHOWWINDOW, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
        WS_EX_TRANSPARENT, WS_POPUP,
    };

    use crate::win32::{
        enable_dpi_awareness, from_wide_ptr, from_wide_slice, parse_owner_hwnd, to_wide,
        write_stdout_utf8,
    };

    const TITLE_FILES: &str = "选择要播放的视频或音频文件";
    const TITLE_FOLDER: &str = "选择要播放的文件夹";
    const TITLE_SUBS: &str = "选择要加载的外挂字幕文件";
    const MEDIA_EXTS: &str =
        "*.mp4;*.mkv;*.avi;*.mov;*.wmv;*.flv;*.webm;*.m4v;*.ts;*.m2ts;\
         *.rmvb;*.mpg;*.mpeg;*.vob;*.3gp;*.mp3;*.flac;*.wav;*.aac;\
         *.m4a;*.ogg;*.opus;*.wma";
    const SUB_EXTS: &str =
        "*.ass;*.ssa;*.srt;*.vtt;*.sub;*.idx;*.sup;*.smi;*.sami;*.lrc;*.txt";

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum DialogMode {
        Files,
        Folder,
        Subs,
    }

    // Standard Windows Shell COM GUIDs (immutable since Windows Vista)
    const CLSID_FILE_OPEN_DIALOG: GUID = GUID::from_u128(0xdc1c5a9c_e88a_4dde_a5a1_60f82a20aef7);
    const IID_IFILE_OPEN_DIALOG: GUID = GUID::from_u128(0xd57c7288_d4ad_4768_be02_9d969532d960);
    const IID_ISHELL_ITEM: GUID = GUID::from_u128(0x43826d1e_e718_42ee_bc55_a1e261c37bfe);

    // Exact COM vtable slots verified against MinGW shobjidl.h
    #[repr(C)]
    struct ComObj {
        vtbl: *const *const c_void,
    }

    unsafe fn com_release(obj: *mut ComObj) {
        if !obj.is_null() {
            let f: extern "system" fn(*mut ComObj) -> u32 =
                std::mem::transmute(*(*obj).vtbl.add(2));
            f(obj);
        }
    }

    struct ComPtr(*mut ComObj);
    impl Drop for ComPtr {
        fn drop(&mut self) {
            unsafe { com_release(self.0) };
        }
    }

    unsafe fn shell_item_path(item: *mut ComObj) -> Option<String> {
        let get_display_name: extern "system" fn(*mut ComObj, i32, *mut *mut u16) -> i32 =
            std::mem::transmute(*(*item).vtbl.add(5));
        let mut ptr: *mut u16 = null_mut();
        if get_display_name(item, SIGDN_FILESYSPATH, &mut ptr) >= 0 && !ptr.is_null() {
            let s = from_wide_ptr(ptr);
            CoTaskMemFree(ptr as *const c_void);
            Some(s)
        } else {
            None
        }
    }

    fn normalize_existing_dir(raw: &str) -> Option<String> {
        let trimmed = raw.trim_matches(['\r', '\n']);
        if trimmed.is_empty() {
            return None;
        }
        let mut s = trimmed.replace('/', "\\");
        let b = s.as_bytes();
        if b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
            s.push('\\');
        }
        if Path::new(&s).is_dir() {
            Some(s)
        } else {
            None
        }
    }

    unsafe fn create_dummy_owner() -> HWND {
        let hinst = GetModuleHandleW(null());
        let cls = to_wide("MpvOpenDialogOwner");
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(DefWindowProcW);
        wc.hInstance = hinst;
        wc.lpszClassName = cls.as_ptr();
        RegisterClassExW(&wc);

        let mut pt = POINT { x: 0, y: 0 };
        let fg = GetForegroundWindow();
        let mut mon = null_mut();
        if !fg.is_null() && IsIconic(fg) == 0 {
            let mut rc: RECT = std::mem::zeroed();
            if GetWindowRect(fg, &mut rc) != 0 {
                mon = MonitorFromRect(&rc, MONITOR_DEFAULTTONEAREST);
            }
        }
        if mon.is_null() && GetCursorPos(&mut pt) != 0 {
            mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        }
        if mon.is_null() {
            mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        }
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(mon, &mut mi) != 0 {
            pt.x = (mi.rcWork.left + mi.rcWork.right) / 2;
            pt.y = (mi.rcWork.top + mi.rcWork.bottom) / 2;
        }

        let empty = to_wide("");
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT,
            cls.as_ptr(),
            empty.as_ptr(),
            WS_POPUP,
            pt.x,
            pt.y,
            1,
            1,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        );
        if !hwnd.is_null() {
            SetLayeredWindowAttributes(hwnd, 0, 0, LWA_ALPHA);
            SetWindowPos(hwnd, HWND_TOPMOST, pt.x, pt.y, 1, 1, SWP_SHOWWINDOW | SWP_NOSIZE);
            SetForegroundWindow(hwnd);
        }
        hwnd
    }

    /// Returns 0 on success/cancel, 1 on write error, -1 if IFileOpenDialog unavailable.
    unsafe fn open_dialog_modern(owner: HWND, mode: DialogMode, init_dir: Option<&str>) -> i32 {
        let pick_folder = mode == DialogMode::Folder;
        let mut raw_dlg: *mut c_void = null_mut();
        let hr = CoCreateInstance(
            &CLSID_FILE_OPEN_DIALOG,
            null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_IFILE_OPEN_DIALOG,
            &mut raw_dlg,
        );
        if hr < 0 || raw_dlg.is_null() {
            return -1;
        }
        let dlg = ComPtr(raw_dlg as *mut ComObj);
        let vtbl = (*dlg.0).vtbl;

        let get_options: extern "system" fn(*mut ComObj, *mut u32) -> i32 =
            std::mem::transmute(*vtbl.add(10));
        let set_options: extern "system" fn(*mut ComObj, u32) -> i32 =
            std::mem::transmute(*vtbl.add(9));
        let mut opts: u32 = 0;
        if get_options(dlg.0, &mut opts) >= 0 {
            if pick_folder {
                opts |= FOS_PICKFOLDERS | FOS_PATHMUSTEXIST | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR;
            } else {
                opts |= FOS_ALLOWMULTISELECT
                    | FOS_FILEMUSTEXIST
                    | FOS_PATHMUSTEXIST
                    | FOS_FORCEFILESYSTEM
                    | FOS_NOCHANGEDIR;
            }
            set_options(dlg.0, opts);
        }

        let set_title: extern "system" fn(*mut ComObj, *const u16) -> i32 =
            std::mem::transmute(*vtbl.add(17));
        let title_w = to_wide(match mode {
            DialogMode::Folder => TITLE_FOLDER,
            DialogMode::Subs => TITLE_SUBS,
            DialogMode::Files => TITLE_FILES,
        });
        set_title(dlg.0, title_w.as_ptr());

        // Keep filter strings alive until after Show()
        let (primary_name, primary_spec) = match mode {
            DialogMode::Subs => ("字幕文件", SUB_EXTS),
            _ => ("媒体文件", MEDIA_EXTS),
        };
        let name_primary = to_wide(primary_name);
        let spec_primary = to_wide(primary_spec);
        let name_all = to_wide("所有文件 (*.*)");
        let spec_all = to_wide("*.*");
        let filters = [
            COMDLG_FILTERSPEC {
                pszName: name_primary.as_ptr(),
                pszSpec: spec_primary.as_ptr(),
            },
            COMDLG_FILTERSPEC {
                pszName: name_all.as_ptr(),
                pszSpec: spec_all.as_ptr(),
            },
        ];
        if !pick_folder {
            let set_file_types: extern "system" fn(
                *mut ComObj,
                u32,
                *const COMDLG_FILTERSPEC,
            ) -> i32 = std::mem::transmute(*vtbl.add(4));
            let set_file_type_index: extern "system" fn(*mut ComObj, u32) -> i32 =
                std::mem::transmute(*vtbl.add(5));
            set_file_types(dlg.0, filters.len() as u32, filters.as_ptr());
            set_file_type_index(dlg.0, 1);
        }

        if let Some(dir) = init_dir {
            let dir_w = to_wide(dir);
            let mut folder_raw: *mut c_void = null_mut();
            if SHCreateItemFromParsingName(
                dir_w.as_ptr(),
                null_mut(),
                &IID_ISHELL_ITEM,
                &mut folder_raw,
            ) >= 0
                && !folder_raw.is_null()
            {
                let folder = ComPtr(folder_raw as *mut ComObj);
                let set_folder: extern "system" fn(*mut ComObj, *mut ComObj) -> i32 =
                    std::mem::transmute(*vtbl.add(12));
                set_folder(dlg.0, folder.0);
            }
        }

        let show: extern "system" fn(*mut ComObj, HWND) -> i32 = std::mem::transmute(*vtbl.add(3));
        let show_hr = show(dlg.0, owner);
        let hr_cancelled = (0x8007_0000u32 | ERROR_CANCELLED) as i32;
        if show_hr == hr_cancelled {
            return 0;
        }
        if show_hr < 0 {
            return -1;
        }

        if pick_folder {
            let get_result: extern "system" fn(*mut ComObj, *mut *mut ComObj) -> i32 =
                std::mem::transmute(*vtbl.add(20));
            let mut item_raw: *mut ComObj = null_mut();
            if get_result(dlg.0, &mut item_raw) >= 0 && !item_raw.is_null() {
                let item = ComPtr(item_raw);
                if let Some(p) = shell_item_path(item.0) {
                    return if write_stdout_utf8(&format!("{p}\n")) { 0 } else { 1 };
                }
            }
            1
        } else {
            let get_results: extern "system" fn(*mut ComObj, *mut *mut ComObj) -> i32 =
                std::mem::transmute(*vtbl.add(27));
            let mut arr_raw: *mut ComObj = null_mut();
            if get_results(dlg.0, &mut arr_raw) < 0 || arr_raw.is_null() {
                return 1;
            }
            let arr = ComPtr(arr_raw);
            let avtbl = (*arr.0).vtbl;
            let get_count: extern "system" fn(*mut ComObj, *mut u32) -> i32 =
                std::mem::transmute(*avtbl.add(7));
            let get_item_at: extern "system" fn(*mut ComObj, u32, *mut *mut ComObj) -> i32 =
                std::mem::transmute(*avtbl.add(8));
            let mut count = 0u32;
            if get_count(arr.0, &mut count) < 0 {
                return 1;
            }
            let mut rc = 0;
            for i in 0..count {
                let mut item_raw: *mut ComObj = null_mut();
                if get_item_at(arr.0, i, &mut item_raw) >= 0 && !item_raw.is_null() {
                    let item = ComPtr(item_raw);
                    if let Some(p) = shell_item_path(item.0) {
                        if !write_stdout_utf8(&format!("{p}\n")) {
                            rc = 1;
                        }
                    }
                }
            }
            rc
        }
    }

    unsafe fn open_files_fallback(owner: HWND, mode: DialogMode, init_dir: Option<&str>) -> i32 {
        let mut buf = vec![0u16; 65536];
        let mut filter: Vec<u16> = Vec::new();
        let (primary_name, primary_spec, title) = match mode {
            DialogMode::Subs => ("字幕文件", SUB_EXTS, TITLE_SUBS),
            _ => ("媒体文件", MEDIA_EXTS, TITLE_FILES),
        };
        for part in [primary_name, primary_spec, "所有文件 (*.*)", "*.*"] {
            filter.extend(part.encode_utf16());
            filter.push(0);
        }
        filter.push(0);
        let title_w = to_wide(title);
        let init_w = init_dir.map(to_wide);

        let mut ofn: OPENFILENAMEW = std::mem::zeroed();
        ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
        ofn.hwndOwner = owner;
        ofn.lpstrFilter = filter.as_ptr();
        ofn.nFilterIndex = 1;
        ofn.lpstrFile = buf.as_mut_ptr();
        ofn.nMaxFile = buf.len() as u32;
        ofn.lpstrInitialDir = init_w.as_ref().map_or(null(), |v| v.as_ptr());
        ofn.lpstrTitle = title_w.as_ptr();
        ofn.Flags = OFN_EXPLORER
            | OFN_ALLOWMULTISELECT
            | OFN_FILEMUSTEXIST
            | OFN_PATHMUSTEXIST
            | OFN_NOCHANGEDIR
            | OFN_HIDEREADONLY;

        if GetOpenFileNameW(&mut ofn) == 0 {
            return if CommDlgExtendedError() == 0 { 0 } else { 1 };
        }

        let first_len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        if first_len == 0 {
            return 0;
        }
        let first = String::from_utf16_lossy(&buf[..first_len]);
        if buf.get(first_len + 1).copied().unwrap_or(0) == 0 {
            return if write_stdout_utf8(&format!("{first}\n")) { 0 } else { 1 };
        }

        let sep = if first.ends_with('\\') { "" } else { "\\" };
        let mut idx = first_len + 1;
        let mut rc = 0;
        while idx < buf.len() && buf[idx] != 0 {
            let rel_end = buf[idx..]
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(buf.len() - idx);
            let name = String::from_utf16_lossy(&buf[idx..idx + rel_end]);
            if !write_stdout_utf8(&format!("{first}{sep}{name}\n")) {
                rc = 1;
            }
            idx += rel_end + 1;
        }
        rc
    }

    unsafe extern "system" fn browse_callback(
        hwnd: HWND,
        umsg: u32,
        _lparam: LPARAM,
        lpdata: LPARAM,
    ) -> i32 {
        if umsg == BFFM_INITIALIZED && lpdata != 0 {
            SendMessageW(hwnd, BFFM_SETSELECTIONW, 1, lpdata);
        }
        0
    }

    unsafe fn open_folder_fallback(owner: HWND, init_dir: Option<&str>, com_init: bool) -> i32 {
        let mut display_name = [0u16; MAX_PATH as usize];
        let mut path_buf = [0u16; MAX_PATH as usize];
        let title_w = to_wide(TITLE_FOLDER);
        let init_w = init_dir.map(to_wide);

        let mut bi: BROWSEINFOW = std::mem::zeroed();
        bi.hwndOwner = owner;
        bi.pszDisplayName = display_name.as_mut_ptr();
        bi.lpszTitle = title_w.as_ptr();
        bi.ulFlags = BIF_RETURNONLYFSDIRS
            | if com_init {
                BIF_NEWDIALOGSTYLE | BIF_EDITBOX
            } else {
                0
            };
        bi.lpfn = Some(browse_callback);
        bi.lParam = init_w.as_ref().map_or(0, |v| v.as_ptr() as LPARAM);

        let pidl = SHBrowseForFolderW(&mut bi);
        if pidl.is_null() {
            return 0;
        }
        let ok = SHGetPathFromIDListW(pidl, path_buf.as_mut_ptr()) != 0;
        CoTaskMemFree(pidl as *const c_void);
        if !ok {
            return 1;
        }
        let path = from_wide_slice(&path_buf);
        if write_stdout_utf8(&format!("{path}\n")) { 0 } else { 1 }
    }

    pub fn run(args: &[String]) -> i32 {
        enable_dpi_awareness();
        let Some(mode_arg) = args.first() else {
            return 2;
        };
        let mode = if mode_arg.eq_ignore_ascii_case("files") {
            DialogMode::Files
        } else if mode_arg.eq_ignore_ascii_case("folder") {
            DialogMode::Folder
        } else if mode_arg.eq_ignore_ascii_case("subs")
            || mode_arg.eq_ignore_ascii_case("subtitles")
        {
            DialogMode::Subs
        } else {
            return 2;
        };

        let mut init_dir: Option<String> = None;
        let mut external_owner: HWND = null_mut();
        let mut i = 1;
        while i < args.len() {
            if args[i].eq_ignore_ascii_case("--owner-hwnd") && i + 1 < args.len() {
                external_owner = parse_owner_hwnd(&args[i + 1]);
                i += 2;
            } else if init_dir.is_none() && !args[i].is_empty() {
                init_dir = normalize_existing_dir(&args[i]);
                i += 1;
            } else {
                i += 1;
            }
        }

        unsafe {
            let com_init =
                CoInitializeEx(null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32)
                    >= 0;
            let own_dummy = if external_owner.is_null() {
                create_dummy_owner()
            } else {
                null_mut()
            };
            let owner = if !external_owner.is_null() {
                external_owner
            } else {
                own_dummy
            };

            let mut rc = if com_init {
                open_dialog_modern(owner, mode, init_dir.as_deref())
            } else {
                -1
            };
            if rc < 0 {
                rc = match mode {
                    DialogMode::Folder => {
                        open_folder_fallback(owner, init_dir.as_deref(), com_init)
                    }
                    DialogMode::Files | DialogMode::Subs => {
                        open_files_fallback(owner, mode, init_dir.as_deref())
                    }
                };
            }

            if !own_dummy.is_null() {
                DestroyWindow(own_dummy);
            }
            if com_init {
                CoUninitialize();
            }
            rc
        }
    }
}

#[cfg(windows)]
pub fn run(args: &[String]) -> i32 {
    imp::run(args)
}

#[cfg(not(windows))]
pub fn run(_args: &[String]) -> i32 {
    eprintln!("dialog mode is only supported on Windows");
    1
}
