//! Unified lightweight native Win32 helper (`mpv-helper.exe`) for mpv 简体中文汉化版.
//!
//! Subcommands:
//!   mpv-helper.exe dialog  files|folder [initial_dir] [--owner-hwnd <hwnd>]
//!   mpv-helper.exe updater [--check] [--install-dir <dir>] [--repo <owner/repo>] [--mpv-pid <pid>] [--owner-hwnd <hwnd>]
//!   mpv-helper.exe ai-sub  --gui|--translate ...

#![cfg_attr(windows, windows_subsystem = "windows")]
#![cfg_attr(not(windows), allow(dead_code))]

mod ai_sub;
mod dialog;
mod updater;
#[cfg(windows)]
mod win32;

fn main() {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    let exit_code = match args.first().map(|s| s.as_str()) {
        Some("dialog") => dialog::run(&args[1..]),
        Some("updater") => updater::run(&args[1..]),
        Some("ai-sub") => ai_sub::run(&args[1..]),
        _ => 2,
    };
    std::process::exit(exit_code);
}
