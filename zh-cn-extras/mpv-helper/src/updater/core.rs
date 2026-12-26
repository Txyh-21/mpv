//! Cross-platform updater core logic:
//! - Reading/writing `portable_config/script-opts/updater.conf` & `version.txt`
//! - Release tag extraction + percent-decoding from GitHub redirect `Location`
//! - SHA-256 verification against `SHA256SUMS.txt`
//! - Safe ZIP extraction preserving user configs, self-exe `.old` swap, deferred `version.txt`,
//!   writable precheck, and obsolete file cleanup

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

pub const DEFAULT_REPO: &str = "Txyh-21/mpv";

/// Relative paths inside `install_dir` that must NEVER be overwritten if the user already has them.
const PRESERVE_PATHS: &[&str] = &[
    "portable_config/mpv.conf",
    "portable_config/input.conf",
    "portable_config/script-opts/modernz.conf",
    "portable_config/script-opts/thumbfast.conf",
    "portable_config/script-opts/updater.conf",
    "portable_config/script-opts/autoload.conf",
    "portable_config/script-opts/ai_sub.json",
];

/// Legacy or unneeded files cleaned up automatically on upgrade.
pub const OBSOLETE_FILES: &[&str] = &[
    "LICENSE",
    "LICENSE.GPL",
    "LICENSE.LGPL",
    "COPYING",
    "Copyright",
    "README.md",
    "build-details.md",
    "portable_config/scripts/modernz_persist.lua",
    "mpv-updater.ps1",
    "mpv-updater-gui.exe",
    "mpv-open-dialog.exe",
    "mpv-ai-sub.exe",
    "mpv-helper.exe.old",
    "mpv.exe.old",
    "mpv.com.old",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdaterConfig {
    pub auto_check: String,
    pub check_interval_hours: String,
    pub use_proxy: bool,
    pub proxy_url: String,
}

impl Default for UpdaterConfig {
    fn default() -> Self {
        Self {
            auto_check: "yes".into(),
            check_interval_hours: "24".into(),
            use_proxy: false,
            proxy_url: String::new(),
        }
    }
}

fn is_truthy(val: &str) -> bool {
    val.eq_ignore_ascii_case("yes") || val.eq_ignore_ascii_case("true") || val == "1"
}

pub fn config_path(install_dir: &Path) -> PathBuf {
    install_dir
        .join("portable_config")
        .join("script-opts")
        .join("updater.conf")
}

pub fn read_config(install_dir: &Path) -> UpdaterConfig {
    let mut cfg = UpdaterConfig::default();
    let Ok(bytes) = fs::read(config_path(install_dir)) else {
        return cfg;
    };
    let raw = String::from_utf8_lossy(&bytes);
    let text = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    for line in text.lines() {
        let s = line.trim();
        if s.is_empty() || s.starts_with('#') {
            continue;
        }
        let Some((k, v)) = s.split_once('=') else {
            continue;
        };
        let k = k.trim();
        let v = v.trim();
        match k {
            "auto_check" => cfg.auto_check = v.to_string(),
            "check_interval_hours" => cfg.check_interval_hours = v.to_string(),
            "use_proxy" => cfg.use_proxy = is_truthy(v),
            "proxy_url" => cfg.proxy_url = v.to_string(),
            _ => {}
        }
    }
    cfg
}

pub fn save_config(install_dir: &Path, cfg: &UpdaterConfig) -> io::Result<()> {
    let path = config_path(install_dir);
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let auto_check = if cfg.auto_check.is_empty() {
        "yes"
    } else {
        &cfg.auto_check
    };
    let interval = if cfg.check_interval_hours.is_empty() {
        "24"
    } else {
        &cfg.check_interval_hours
    };
    let use_proxy = if cfg.use_proxy { "yes" } else { "no" };
    let body = format!(
        "# mpv 简体中文汉化版 自动更新配置\r\n\
         # 可在「右键 → 工具 → 检查更新...」窗口中直接切换代理并自动保存\r\n\r\n\
         auto_check={auto_check}\r\n\
         check_interval_hours={interval}\r\n\
         use_proxy={use_proxy}\r\n\
         proxy_url={}\r\n",
        cfg.proxy_url
    );
    fs::write(path, body)
}

pub fn read_local_version(install_dir: &Path) -> String {
    let path = install_dir.join("version.txt");
    match fs::read(path) {
        Ok(bytes) => {
            let raw = String::from_utf8_lossy(&bytes);
            let trimmed = raw.strip_prefix('\u{feff}').unwrap_or(&raw).trim();
            if trimmed.is_empty() {
                "未知".into()
            } else {
                trimmed.to_string()
            }
        }
        Err(_) => "未知".into(),
    }
}

pub fn write_last_check_timestamp(install_dir: &Path) {
    let path = install_dir
        .join("portable_config")
        .join(".last_update_check");
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        let _ = fs::create_dir_all(parent);
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let _ = fs::write(path, now.to_string());
}

pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn extract_tag_from_location(location: &str) -> Option<String> {
    let marker = "/releases/tag/";
    let idx = location.find(marker)?;
    let rest = &location[idx + marker.len()..];
    let end = rest
        .find(['/', '?', '#', '\r', '\n'])
        .unwrap_or(rest.len());
    let raw = &rest[..end];
    if raw.is_empty() {
        return None;
    }
    let decoded = percent_decode(raw);
    let trimmed = decoded.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

pub fn sanitize_tag_for_dir(tag: &str) -> String {
    tag.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

pub fn compute_file_sha256_hex(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 32768];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02X}");
    }
    Ok(hex)
}

/// Parses a standard `SHA256SUMS.txt` (`<hex>  <filename>`) and returns the uppercase hex digest
/// matching `asset_name`. Tolerates UTF-8 BOM and comment/single-token lines.
pub fn parse_sha256sums(text: &str, asset_name: &str) -> Option<String> {
    let clean = text.strip_prefix('\u{feff}').unwrap_or(text);
    for line in clean.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let (Some(hash), Some(raw_name)) = (parts.next(), parts.next()) else {
            continue;
        };
        let name = raw_name.trim_start_matches('*');
        if name == asset_name && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(hash.to_ascii_uppercase());
        }
    }
    None
}

fn strip_markdown_inline(s: &str) -> String {
    // Convert markdown links `[label](url)` -> `label`, then strip `**` and `` ` ``
    let mut no_links = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(lb) = rest.find('[') {
        no_links.push_str(&rest[..lb]);
        let after_lb = &rest[lb + 1..];
        if let Some(rb) = after_lb.find("](") {
            let label = &after_lb[..rb];
            let after_mid = &after_lb[rb + 2..];
            if let Some(rp) = after_mid.find(')') {
                no_links.push_str(label);
                rest = &after_mid[rp + 1..];
                continue;
            }
        }
        no_links.push('[');
        rest = after_lb;
    }
    no_links.push_str(rest);
    no_links.replace("**", "").replace('`', "")
}

/// Formats GitHub Release Markdown body into a concise plain-text summary suitable for Win32 MessageBox.
pub fn format_release_notes_summary(raw_md: &str, max_lines: usize, max_chars: usize) -> String {
    let clean = raw_md.strip_prefix('\u{feff}').unwrap_or(raw_md);
    let mut out_lines: Vec<String> = Vec::new();
    let mut total_chars = 0usize;
    let mut truncated = false;

    for raw_line in clean.lines() {
        let trimmed_end = raw_line.trim_end();
        let trimmed = trimmed_end.trim_start();
        if trimmed.is_empty() {
            continue;
        }
        // Skip redundant top-level changelog header (already titled in the dialog)
        if trimmed.starts_with('#') {
            let heading = trimmed.trim_start_matches('#').trim();
            if heading.contains("本次更新")
                || heading.eq_ignore_ascii_case("what's changed")
                || heading.eq_ignore_ascii_case("changelog")
            {
                continue;
            }
            let plain = strip_markdown_inline(heading);
            if plain.is_empty() {
                continue;
            }
            if out_lines.len() >= max_lines {
                truncated = true;
                break;
            }
            let line = format!("【{plain}】");
            let chars = line.chars().count();
            if total_chars + chars > max_chars && !out_lines.is_empty() {
                truncated = true;
                break;
            }
            total_chars += chars + 1;
            out_lines.push(line);
            continue;
        }

        let indent = trimmed_end.len() - trimmed.len();
        let formatted = if let Some(item) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            let plain = strip_markdown_inline(item.trim());
            if indent >= 2 {
                format!("  ◦ {plain}")
            } else {
                format!("• {plain}")
            }
        } else {
            strip_markdown_inline(trimmed)
        };
        if formatted.is_empty() {
            continue;
        }
        if out_lines.len() >= max_lines {
            truncated = true;
            break;
        }
        let chars = formatted.chars().count();
        if total_chars + chars > max_chars {
            if out_lines.is_empty() {
                let clipped: String = formatted.chars().take(max_chars).collect();
                out_lines.push(format!("{clipped}…"));
            }
            truncated = true;
            break;
        }
        total_chars += chars + 1;
        out_lines.push(formatted);
    }

    if out_lines.is_empty() {
        return String::new();
    }
    if truncated {
        out_lines.push("…（更多详情请查看 GitHub Releases）".into());
    }
    out_lines.join("\n")
}

/// Checks whether `install_dir` is writable before terminating running `mpv.exe`.
pub fn check_install_dir_writable(install_dir: &Path) -> Result<(), String> {
    let probe = install_dir.join(format!(".mpv-update-probe-{}.tmp", std::process::id()));
    File::create(&probe).map_err(|e| {
        format!(
            "安装目录无写入权限（{}）：{e}\n请以管理员身份运行，或将 mpv 移动到非系统受保护目录后重试。",
            install_dir.display()
        )
    })?;
    let _ = fs::remove_file(&probe);
    Ok(())
}

fn is_preserved_relative(rel_slash: &str) -> bool {
    PRESERVE_PATHS
        .iter()
        .any(|p| p.eq_ignore_ascii_case(rel_slash))
}

fn sanitize_zip_rel_path(name: &str) -> Option<(PathBuf, String)> {
    let normalized = name.replace('\\', "/");
    let mut out = PathBuf::new();
    let mut parts = Vec::new();
    for comp in Path::new(&normalized).components() {
        match comp {
            Component::Normal(os) => {
                out.push(os);
                parts.push(os.to_string_lossy().into_owned());
            }
            Component::CurDir => {}
            _ => return None, // Reject path traversal (`..`, root, prefix)
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some((out, parts.join("/")))
}

fn extract_one_entry(
    archive: &mut zip::ZipArchive<File>,
    idx: usize,
    install_dir: &Path,
) -> Result<(), String> {
    let mut entry = archive
        .by_index(idx)
        .map_err(|e| format!("读取压缩包条目失败：{e}"))?;
    if entry.is_dir() {
        return Ok(());
    }
    let Some((rel_path, rel_slash)) = sanitize_zip_rel_path(entry.name()) else {
        return Ok(());
    };

    let dest = install_dir.join(&rel_path);
    if is_preserved_relative(&rel_slash) && dest.exists() {
        return Ok(());
    }
    if let Some(parent) = dest.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|e| format!("创建目录失败 ({}): {e}", parent.display()))?;
    }

    // Extract into a sibling temp file first so partial writes never corrupt destination
    let mut tmp_name = dest.file_name().unwrap_or_default().to_os_string();
    tmp_name.push(".new");
    let tmp_path = dest.with_file_name(tmp_name);
    {
        let mut out = File::create(&tmp_path)
            .map_err(|e| format!("写入文件失败 ({}): {e}", dest.display()))?;
        if let Err(e) = io::copy(&mut entry, &mut out) {
            drop(out);
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("解压文件失败 ({}): {e}", dest.display()));
        }
    }

    if install_tmp_over_dest(&tmp_path, &dest).is_err() {
        // If dest is locked (e.g., running mpv-helper.exe), rename dest -> dest.old (or .old.<pid>) first
        let mut old_name = dest.file_name().unwrap_or_default().to_os_string();
        old_name.push(".old");
        let old_path = dest.with_file_name(&old_name);
        let _ = fs::remove_file(&old_path);
        if rename_replace(&dest, &old_path).is_err() {
            let mut fallback_name = old_name;
            fallback_name.push(format!(".{}", std::process::id()));
            let fallback_path = dest.with_file_name(fallback_name);
            let _ = fs::remove_file(&fallback_path);
            let _ = rename_replace(&dest, &fallback_path);
        }
        install_tmp_over_dest(&tmp_path, &dest).map_err(|e| {
            let _ = fs::remove_file(&tmp_path);
            format!("替换文件失败 ({}): {e}", dest.display())
        })?;
    }
    Ok(())
}

/// Safely extracts `zip_path` into `install_dir`:
/// - Preserves existing user configs (`PRESERVE_PATHS`).
/// - Handles overwriting the currently running `mpv-helper.exe` by renaming the locked destination
///   to `<dest>.old` (with `.old.<pid>` fallback) before moving the replacement in place.
/// - Defers `version.txt` until all other files succeed so partial failures never misreport version.
/// - Cleans up `OBSOLETE_FILES` (including legacy `mpv-updater.ps1` and old C helper exes).
pub fn extract_and_install_zip(zip_path: &Path, install_dir: &Path) -> Result<(), String> {
    let file = File::open(zip_path).map_err(|e| format!("无法打开更新压缩包：{e}"))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("更新压缩包格式无效或已损坏：{e}"))?;

    let mut deferred_version_indices = Vec::new();
    for i in 0..archive.len() {
        let is_version = {
            let entry = archive
                .by_index(i)
                .map_err(|e| format!("读取压缩包条目失败：{e}"))?;
            !entry.is_dir()
                && sanitize_zip_rel_path(entry.name())
                    .is_some_and(|(_, rel)| rel.eq_ignore_ascii_case("version.txt"))
        };
        if is_version {
            deferred_version_indices.push(i);
            continue;
        }
        extract_one_entry(&mut archive, i, install_dir)?;
    }
    for i in deferred_version_indices {
        extract_one_entry(&mut archive, i, install_dir)?;
    }

    cleanup_obsolete_files(install_dir);
    Ok(())
}

fn install_tmp_over_dest(tmp_path: &Path, dest: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        if crate::win32::replace_file_atomic(tmp_path, dest).is_ok() {
            return Ok(());
        }
    }
    fs::rename(tmp_path, dest)
}

fn rename_replace(src: &Path, dst: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        if crate::win32::replace_file_atomic(src, dst).is_ok() {
            return Ok(());
        }
    }
    fs::rename(src, dst)
}

pub fn cleanup_obsolete_files(install_dir: &Path) {
    for rel in OBSOLETE_FILES {
        let p = install_dir.join(rel);
        if p.exists() {
            let _ = fs::remove_file(p);
        }
    }
    // Also clean up any `.old.<pid>` leftovers from previous locked-exe swaps
    if let Ok(entries) = fs::read_dir(install_dir) {
        for ent in entries.flatten() {
            let name = ent.file_name().to_string_lossy().to_ascii_lowercase();
            if name.starts_with("mpv-helper.exe.old.")
                || name.starts_with("mpv.exe.old.")
                || name.starts_with("mpv.com.old.")
            {
                let _ = fs::remove_file(ent.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn test_extract_tag_from_location() {
        assert_eq!(
            extract_tag_from_location("https://github.com/Txyh-21/mpv/releases/tag/v1.4.4"),
            Some("v1.4.4".into())
        );
        assert_eq!(
            extract_tag_from_location("https://github.com/Txyh-21/mpv/releases/tag/v1.5%2Bbeta?x=1"),
            Some("v1.5+beta".into())
        );
        assert_eq!(
            extract_tag_from_location("https://github.com/Txyh-21/mpv/releases"),
            None
        );
    }

    #[test]
    fn test_parse_sha256sums_bom_and_single_token_lines() {
        let h = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let text = format!("\u{feff}SHA256SUMS\n# comment\nmalformed_single_token\n{h} *mpv-zh-CN-v1.5-win64.zip\n");
        assert_eq!(
            parse_sha256sums(&text, "mpv-zh-CN-v1.5-win64.zip"),
            Some(h.to_ascii_uppercase())
        );
    }

    #[test]
    fn test_read_config_gbk_resilient() {
        let dir = std::env::temp_dir().join("mpv_helper_test_gbk_cfg");
        let _ = fs::remove_dir_all(&dir);
        let p = config_path(&dir);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        // Raw GBK bytes in comment line + valid ASCII keys
        let mut raw = b"# \xd6\xd0\xce\xc4\xd7\xa2\xca\xcd\r\nuse_proxy=yes\r\nproxy_url=http://127.0.0.1:7890\r\n".to_vec();
        raw.extend_from_slice(b"check_interval_hours=48\r\n");
        fs::write(&p, raw).unwrap();
        let cfg = read_config(&dir);
        assert!(cfg.use_proxy);
        assert_eq!(cfg.proxy_url, "http://127.0.0.1:7890");
        assert_eq!(cfg.check_interval_hours, "48");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_config_roundtrip() {
        let dir = std::env::temp_dir().join("mpv_helper_test_updater_cfg");
        let _ = fs::remove_dir_all(&dir);
        let cfg = UpdaterConfig {
            auto_check: "no".into(),
            check_interval_hours: "12".into(),
            use_proxy: true,
            proxy_url: "http://127.0.0.1:7890".into(),
        };
        save_config(&dir, &cfg).unwrap();
        let loaded = read_config(&dir);
        assert_eq!(loaded, cfg);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_sha256_and_zip_install_preserves_user_config() {
        let dir = std::env::temp_dir().join("mpv_helper_test_zip_install");
        let _ = fs::remove_dir_all(&dir);
        let install = dir.join("install");
        fs::create_dir_all(install.join("portable_config/scripts")).unwrap();
        fs::write(install.join("portable_config/mpv.conf"), "user-custom=yes\n").unwrap();
        fs::write(install.join("mpv-updater.ps1"), "old ps1").unwrap();
        fs::write(install.join("portable_config/scripts/modernz_persist.lua"), "old").unwrap();

        let zip_path = dir.join("mpv-zh-CN-v1.5.zip");
        {
            let f = File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("version.txt", opts).unwrap();
            zw.write_all(b"v1.5\n").unwrap();
            zw.start_file("portable_config/mpv.conf", opts).unwrap();
            zw.write_all(b"default-conf\n").unwrap();
            zw.start_file("portable_config/scripts/updater.lua", opts).unwrap();
            zw.write_all(b"-- new updater\n").unwrap();
            zw.finish().unwrap();
        }

        let digest = compute_file_sha256_hex(&zip_path).unwrap();
        let sums = format!("{}  mpv-zh-CN-v1.5.zip\n", digest.to_lowercase());
        assert_eq!(
            parse_sha256sums(&sums, "mpv-zh-CN-v1.5.zip"),
            Some(digest)
        );

        extract_and_install_zip(&zip_path, &install).unwrap();
        assert_eq!(read_local_version(&install), "v1.5");
        // User's mpv.conf must be preserved
        assert_eq!(
            fs::read_to_string(install.join("portable_config/mpv.conf")).unwrap(),
            "user-custom=yes\n"
        );
        // New script installed
        assert!(install.join("portable_config/scripts/updater.lua").exists());
        // Legacy files removed
        assert!(!install.join("mpv-updater.ps1").exists());
        assert!(!install.join("portable_config/scripts/modernz_persist.lua").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_format_release_notes_summary() {
        let md = concat!(
            "\u{feff}### 本次更新内容（v2.1.0）\n",
            "- **新增功能**：支持 [外挂字幕](https://example.com) 加载与 `mpv-helper.exe`\n",
            "  - 子项详情：保留配置\n",
            "- **修复问题**：同步硬件解码项\n",
        );
        let summary = format_release_notes_summary(md, 10, 500);
        assert!(!summary.contains("本次更新内容"));
        assert!(summary.contains("• 新增功能：支持 外挂字幕 加载与 mpv-helper.exe"));
        assert!(summary.contains("  ◦ 子项详情：保留配置"));
        assert!(summary.contains("• 修复问题：同步硬件解码项"));

        let short = format_release_notes_summary(md, 1, 500);
        assert!(short.contains("更多详情"));
    }
}
