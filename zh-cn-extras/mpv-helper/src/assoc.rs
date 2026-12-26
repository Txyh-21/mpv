//! HKCU-only Windows file association & Explorer context menu registration (no admin required).
//!
//! Usage:
//!   mpv-helper.exe assoc register   [--exe <path\to\mpv.exe>] [--owner-hwnd <hwnd>]
//!   mpv-helper.exe assoc unregister [--owner-hwnd <hwnd>]

#[cfg(windows)]
mod imp {
    use std::path::PathBuf;
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW,
        RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, KEY_WRITE, REG_OPTION_NON_VOLATILE,
        REG_SZ,
    };
    use windows_sys::Win32::UI::Shell::{
        SHChangeNotify, ShellExecuteW, SHCNE_ASSOCCHANGED, SHCNF_IDLIST,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        IDYES, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, MB_YESNO, SW_SHOWNORMAL,
    };

    use crate::win32::{enable_dpi_awareness, msg_box, parse_owner_hwnd, to_wide};

    const PROG_ID: &str = "MpvZhCN.Media";
    const APP_NAME: &str = "mpv 简体中文汉化版";
    const APP_DESC: &str = "开源高清媒体播放器（简体中文汉化版）";
    const REG_APP_KEY: &str = "mpv-zh-CN";
    const CTX_MENU_KEY: &str = "MpvZhCNPlay";

    const MEDIA_EXTENSIONS: &[&str] = &[
        // Video
        ".mp4", ".mkv", ".avi", ".mov", ".wmv", ".flv", ".webm", ".m4v", ".ts", ".m2ts", ".mts",
        ".rmvb", ".rm", ".mpg", ".mpeg", ".vob", ".3gp", ".ogv", ".asf", ".f4v", ".divx",
        // Audio
        ".mp3", ".flac", ".wav", ".aac", ".m4a", ".ogg", ".opus", ".wma", ".ape", ".alac", ".aiff",
        ".wv", ".mka", ".m3u8",
    ];

    unsafe fn reg_set_sz(subkey: &str, value_name: Option<&str>, data: &str) -> Result<(), u32> {
        let sk_w = to_wide(subkey);
        let mut hkey: HKEY = null_mut();
        let rc = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            sk_w.as_ptr(),
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            null(),
            &mut hkey,
            null_mut(),
        );
        if rc != 0 {
            return Err(rc);
        }
        let val_w = value_name.map(to_wide);
        let data_w = to_wide(data);
        let res = RegSetValueExW(
            hkey,
            val_w.as_ref().map_or(null(), |v| v.as_ptr()),
            0,
            REG_SZ,
            data_w.as_ptr() as *const u8,
            (data_w.len() * 2) as u32,
        );
        RegCloseKey(hkey);
        if res != 0 {
            Err(res)
        } else {
            Ok(())
        }
    }

    unsafe fn reg_delete_tree(subkey: &str) {
        let sk_w = to_wide(subkey);
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, sk_w.as_ptr());
    }

    unsafe fn reg_delete_value(subkey: &str, value_name: &str) {
        let sk_w = to_wide(subkey);
        let mut hkey: HKEY = null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, sk_w.as_ptr(), 0, KEY_SET_VALUE, &mut hkey) == 0 {
            let val_w = to_wide(value_name);
            let _ = RegDeleteValueW(hkey, val_w.as_ptr());
            RegCloseKey(hkey);
        }
    }

    fn resolve_mpv_exe(explicit: Option<&str>) -> Option<String> {
        if let Some(p) = explicit {
            let trimmed = p.trim();
            if !trimmed.is_empty() {
                let norm = trimmed.replace('/', "\\");
                if PathBuf::from(&norm).is_file() {
                    return Some(norm);
                }
            }
        }
        let exe = std::env::current_exe().ok()?;
        let mpv = exe.parent()?.join("mpv.exe");
        if mpv.is_file() {
            Some(mpv.to_string_lossy().replace('/', "\\"))
        } else {
            None
        }
    }

    unsafe fn register_all(mpv_exe: &str) -> Result<(), u32> {
        let open_cmd = format!("\"{mpv_exe}\" \"%1\"");
        let icon_val = format!("\"{mpv_exe}\",0");

        // 1. ProgID: MpvZhCN.Media
        reg_set_sz(&format!("Software\\Classes\\{PROG_ID}"), None, "mpv 媒体文件")?;
        reg_set_sz(
            &format!("Software\\Classes\\{PROG_ID}\\DefaultIcon"),
            None,
            &icon_val,
        )?;
        reg_set_sz(
            &format!("Software\\Classes\\{PROG_ID}\\shell\\open\\command"),
            None,
            &open_cmd,
        )?;

        // 2. Applications\mpv.exe
        reg_set_sz(
            "Software\\Classes\\Applications\\mpv.exe",
            Some("FriendlyAppName"),
            APP_NAME,
        )?;
        reg_set_sz(
            "Software\\Classes\\Applications\\mpv.exe\\DefaultIcon",
            None,
            &icon_val,
        )?;
        reg_set_sz(
            "Software\\Classes\\Applications\\mpv.exe\\shell\\open\\command",
            None,
            &open_cmd,
        )?;

        // 3. Capabilities & RegisteredApplications (surfaces in Windows Default Apps)
        let cap_base = "Software\\mpv-zh-CN\\Capabilities";
        reg_set_sz(cap_base, Some("ApplicationName"), APP_NAME)?;
        reg_set_sz(cap_base, Some("ApplicationDescription"), APP_DESC)?;
        reg_set_sz(
            "Software\\RegisteredApplications",
            Some(REG_APP_KEY),
            cap_base,
        )?;

        for &ext in MEDIA_EXTENSIONS {
            reg_set_sz(
                &format!("Software\\Classes\\{ext}\\OpenWithProgids"),
                Some(PROG_ID),
                "",
            )?;
            reg_set_sz(
                "Software\\Classes\\Applications\\mpv.exe\\SupportedTypes",
                Some(ext),
                "",
            )?;
            reg_set_sz(
                &format!("{cap_base}\\FileAssociations"),
                Some(ext),
                PROG_ID,
            )?;
        }

        // 4. Explorer right-click menu ("使用 mpv 播放") on folders, video, and audio files
        for base in [
            format!("Software\\Classes\\Directory\\shell\\{CTX_MENU_KEY}"),
            format!("Software\\Classes\\SystemFileAssociations\\video\\shell\\{CTX_MENU_KEY}"),
            format!("Software\\Classes\\SystemFileAssociations\\audio\\shell\\{CTX_MENU_KEY}"),
        ] {
            reg_set_sz(&base, None, "使用 mpv 播放")?;
            reg_set_sz(&base, Some("Icon"), &icon_val)?;
            reg_set_sz(&format!("{base}\\command"), None, &open_cmd)?;
        }

        SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, null(), null());
        Ok(())
    }

    unsafe fn unregister_all() {
        reg_delete_value("Software\\RegisteredApplications", REG_APP_KEY);
        reg_delete_tree("Software\\mpv-zh-CN");
        reg_delete_tree(&format!("Software\\Classes\\{PROG_ID}"));
        reg_delete_tree("Software\\Classes\\Applications\\mpv.exe");

        for &ext in MEDIA_EXTENSIONS {
            reg_delete_value(&format!("Software\\Classes\\{ext}\\OpenWithProgids"), PROG_ID);
        }

        for base in [
            format!("Software\\Classes\\Directory\\shell\\{CTX_MENU_KEY}"),
            format!("Software\\Classes\\SystemFileAssociations\\video\\shell\\{CTX_MENU_KEY}"),
            format!("Software\\Classes\\SystemFileAssociations\\audio\\shell\\{CTX_MENU_KEY}"),
        ] {
            reg_delete_tree(&base);
        }

        SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, null(), null());
    }

    pub fn run(args: &[String]) -> i32 {
        enable_dpi_awareness();
        let Some(action) = args.first() else {
            return 2;
        };

        let mut exe_arg: Option<&str> = None;
        let mut owner_hwnd = null_mut();
        let mut i = 1;
        while i < args.len() {
            if args[i].eq_ignore_ascii_case("--exe") && i + 1 < args.len() {
                exe_arg = Some(args[i + 1].as_str());
                i += 2;
            } else if args[i].eq_ignore_ascii_case("--owner-hwnd") && i + 1 < args.len() {
                owner_hwnd = parse_owner_hwnd(&args[i + 1]);
                i += 2;
            } else {
                i += 1;
            }
        }

        if action.eq_ignore_ascii_case("register") {
            let Some(mpv_exe) = resolve_mpv_exe(exe_arg) else {
                msg_box(
                    owner_hwnd,
                    "未在安装目录找到 mpv.exe，无法注册文件关联。",
                    "注册文件关联失败",
                    MB_OK | MB_ICONWARNING,
                );
                return 1;
            };
            unsafe {
                match register_all(&mpv_exe) {
                    Ok(()) => {
                        let prompt = format!(
                            "已为当前用户注册 {} 种常见音视频格式，并添加资源管理器右键「使用 mpv 播放」菜单（无需管理员权限）。\n\n是否立即打开 Windows「默认应用」设置以将 mpv 设为默认视频播放器？",
                            MEDIA_EXTENSIONS.len()
                        );
                        if msg_box(
                            owner_hwnd,
                            &prompt,
                            "文件关联已注册",
                            MB_YESNO | MB_ICONINFORMATION,
                        ) == IDYES
                        {
                            let verb = to_wide("open");
                            let target = to_wide("ms-settings:defaultapps");
                            ShellExecuteW(
                                owner_hwnd,
                                verb.as_ptr(),
                                target.as_ptr(),
                                null(),
                                null(),
                                SW_SHOWNORMAL,
                            );
                        }
                        0
                    }
                    Err(code) => {
                        msg_box(
                            owner_hwnd,
                            &format!("写入当前用户注册表失败（错误码 {code}）。"),
                            "注册文件关联失败",
                            MB_OK | MB_ICONWARNING,
                        );
                        1
                    }
                }
            }
        } else if action.eq_ignore_ascii_case("unregister") {
            unsafe {
                unregister_all();
            }
            msg_box(
                owner_hwnd,
                "已取消 mpv 简体中文汉化版的文件关联及资源管理器右键菜单项。",
                "已取消文件关联",
                MB_OK | MB_ICONINFORMATION,
            );
            0
        } else {
            2
        }
    }
}

#[cfg(windows)]
pub fn run(args: &[String]) -> i32 {
    imp::run(args)
}

#[cfg(not(windows))]
pub fn run(_args: &[String]) -> i32 {
    eprintln!("assoc mode is only supported on Windows");
    1
}
