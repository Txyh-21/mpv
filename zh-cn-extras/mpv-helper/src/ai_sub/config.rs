//! Persistent AI subtitle configuration (`portable_config/script-opts/ai_sub.json`)
//! and OpenAI-compatible endpoint URL utilities.

use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

fn default_target_lang() -> String {
    "简体中文".into()
}
fn default_output_mode() -> String {
    "pure".into()
}
fn default_api_base_url() -> String {
    "https://api.openai.com/v1".into()
}
fn default_model() -> String {
    "gpt-4o-mini".into()
}
fn default_reasoning_effort() -> String {
    "auto".into()
}
fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AiSubConfig {
    #[serde(default = "default_target_lang")]
    pub target_lang: String,
    #[serde(default)]
    pub custom_lang: String,
    #[serde(default = "default_output_mode")]
    pub output_mode: String,
    #[serde(default = "default_api_base_url")]
    pub api_base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default = "default_model")]
    pub model: String,
    #[serde(default = "default_reasoning_effort")]
    pub reasoning_effort: String,
    #[serde(default)]
    pub use_proxy: bool,
    #[serde(default)]
    pub save_next_to_video: bool,
    #[serde(default = "default_true")]
    pub preserve_ass_styles: bool,
}

impl Default for AiSubConfig {
    fn default() -> Self {
        Self {
            target_lang: default_target_lang(),
            custom_lang: String::new(),
            output_mode: default_output_mode(),
            api_base_url: default_api_base_url(),
            api_key: String::new(),
            model: default_model(),
            reasoning_effort: default_reasoning_effort(),
            use_proxy: false,
            save_next_to_video: false,
            preserve_ass_styles: true,
        }
    }
}

impl AiSubConfig {
    pub fn load(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        let text = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
        let mut cfg: Self = serde_json::from_str(text).unwrap_or_default();
        if cfg.api_base_url.trim().is_empty() {
            cfg.api_base_url = default_api_base_url();
        }
        if cfg.model.trim().is_empty() {
            cfg.model = default_model();
        }
        if cfg.output_mode != "bilingual" {
            cfg.output_mode = default_output_mode();
        }
        if cfg.reasoning_effort.trim().is_empty() {
            cfg.reasoning_effort = default_reasoning_effort();
        }
        cfg
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        fs::write(path, format!("{json}\n"))
    }

    pub fn effective_target_lang(&self) -> &str {
        if self.target_lang == "自定义" && !self.custom_lang.trim().is_empty() {
            return self.custom_lang.trim();
        }
        let t = self.target_lang.trim();
        if t.is_empty() {
            "简体中文"
        } else {
            t
        }
    }

    pub fn is_bilingual(&self) -> bool {
        self.output_mode == "bilingual"
    }
}

pub fn build_endpoint_url(base_url: &str) -> Option<String> {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return None;
    }
    if trimmed.ends_with("/chat/completions") {
        Some(trimmed.to_string())
    } else {
        Some(format!("{trimmed}/chat/completions"))
    }
}

pub fn is_local_endpoint(url: &str) -> bool {
    url.contains("://localhost") || url.contains("://127.0.0.1") || url.contains("://[::1]")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_config_load_save_and_endpoint() {
        let path = std::env::temp_dir().join("mpv_helper_test_ai_sub_cfg.json");
        let _ = fs::remove_file(&path);
        let cfg = AiSubConfig {
            target_lang: "自定义".into(),
            custom_lang: "粤语".into(),
            output_mode: "bilingual".into(),
            api_base_url: "https://example.com/v1/".into(),
            api_key: "sk-test-123".into(),
            model: "gpt-4.1-mini".into(),
            reasoning_effort: "low".into(),
            use_proxy: true,
            save_next_to_video: true,
            preserve_ass_styles: false,
        };
        cfg.save(&path).unwrap();
        let loaded = AiSubConfig::load(&path);
        assert_eq!(loaded, cfg);
        assert_eq!(loaded.effective_target_lang(), "粤语");
        assert_eq!(
            build_endpoint_url(&loaded.api_base_url),
            Some("https://example.com/v1/chat/completions".into())
        );
        assert!(is_local_endpoint("http://127.0.0.1:11434/v1/chat/completions"));
        assert!(!is_local_endpoint("https://api.openai.com/v1/chat/completions"));
        let _ = fs::remove_file(&path);
    }
}
