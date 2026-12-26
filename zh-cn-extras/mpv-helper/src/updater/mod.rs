//! Self-updater entry point: headless `--check` and native GUI mode.

pub mod core;
#[cfg(windows)]
mod gui;
#[cfg(windows)]
mod net;

use std::path::PathBuf;

#[cfg(windows)]
use self::core::DEFAULT_REPO;

fn default_install_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(windows)]
pub fn run(args: &[String]) -> i32 {
    use crate::win32::{parse_owner_hwnd, write_stdout_utf8};
    use self::core::{cleanup_obsolete_files, read_config};
    use self::net::{check_latest_tag, CheckStatus};

    let mut install_dir = default_install_dir();
    let mut repo = DEFAULT_REPO.to_string();
    let mut mpv_pid = 0u32;
    let mut owner_hwnd = std::ptr::null_mut();
    let mut check_only = false;

    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a.eq_ignore_ascii_case("--install-dir") && i + 1 < args.len() {
            install_dir = PathBuf::from(args[i + 1].trim_end_matches(['\\', '/']));
            i += 2;
        } else if a.eq_ignore_ascii_case("--repo") && i + 1 < args.len() {
            let r = args[i + 1].trim();
            if !r.is_empty() {
                repo = r.to_string();
            }
            i += 2;
        } else if a.eq_ignore_ascii_case("--mpv-pid") && i + 1 < args.len() {
            mpv_pid = args[i + 1].trim().parse::<u32>().unwrap_or(0);
            i += 2;
        } else if a.eq_ignore_ascii_case("--owner-hwnd") && i + 1 < args.len() {
            owner_hwnd = parse_owner_hwnd(&args[i + 1]);
            i += 2;
        } else if a.eq_ignore_ascii_case("--check") {
            check_only = true;
            i += 1;
        } else {
            i += 1;
        }
    }

    // Opportunistically clean leftover `.old` / legacy files from previous upgrades
    cleanup_obsolete_files(&install_dir);

    if check_only {
        let cfg = read_config(&install_dir);
        return match check_latest_tag(&repo, cfg.use_proxy, &cfg.proxy_url) {
            CheckStatus::Ok { latest_tag } => {
                write_stdout_utf8(&format!("OK\t{latest_tag}\n"));
                0
            }
            CheckStatus::RateLimit { http_code, .. } => {
                write_stdout_utf8(&format!("RATELIMIT\t{http_code}\n"));
                2
            }
            CheckStatus::Error { message } => {
                write_stdout_utf8(&format!("ERROR\t{message}\n"));
                1
            }
        };
    }

    gui::run_gui(install_dir, repo, mpv_pid, owner_hwnd)
}

#[cfg(not(windows))]
pub fn run(_args: &[String]) -> i32 {
    let _ = default_install_dir();
    eprintln!("updater mode is only supported on Windows");
    1
}
