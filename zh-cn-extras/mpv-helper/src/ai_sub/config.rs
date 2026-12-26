//! Persistent AI subtitle configuration (`portable_config/script-opts/ai_sub.json`),
//! user-defined custom API profiles (zero built-in presets), custom glossary,
//! and OpenAI-compatible endpoint URL utilities.

use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ApiProfile {
    pub name: String,
    #[serde(default)]
    pub api_base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub reasoning_effort: String,
    #[serde(default)]
    pub use_proxy: bool,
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
    #[serde(default)]
    pub active_profile: String,
    #[serde(default)]
    pub profiles: Vec<ApiProfile>,
    #[serde(default)]
    pub glossary: String,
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
            active_profile: String::new(),
            profiles: Vec::new(), // Strictly empty: zero built-in presets
            glossary: String::new(),
        }
    }
}

fn json_str(obj: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    obj.get(key).and_then(|v| v.as_str()).map(|s| s.to_string())
}

fn json_bool(obj: &serde_json::Map<String, Value>, key: &str) -> Option<bool> {
    match obj.get(key)? {
        Value::Bool(b) => Some(*b),
        Value::String(s) => {
            let t = s.trim();
            if t.eq_ignore_ascii_case("true") || t.eq_ignore_ascii_case("yes") || t == "1" {
                Some(true)
            } else if t.eq_ignore_ascii_case("false") || t.eq_ignore_ascii_case("no") || t == "0" {
                Some(false)
            } else {
                None
            }
        }
        Value::Number(n) => n.as_i64().map(|x| x != 0),
        _ => None,
    }
}

fn parse_profiles(val: Option<&Value>) -> Vec<ApiProfile> {
    let Some(Value::Array(arr)) = val else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        let Value::Object(obj) = item else {
            continue;
        };
        let Some(raw_name) = json_str(obj, "name") else {
            continue;
        };
        let name = raw_name.trim().to_string();
        if name.is_empty() || out.iter().any(|p: &ApiProfile| p.name == name) {
            continue;
        }
        let mut prof = ApiProfile {
            name,
            api_base_url: json_str(obj, "api_base_url").unwrap_or_default(),
            api_key: json_str(obj, "api_key").unwrap_or_default(),
            model: json_str(obj, "model").unwrap_or_default(),
            reasoning_effort: json_str(obj, "reasoning_effort").unwrap_or_else(default_reasoning_effort),
            use_proxy: json_bool(obj, "use_proxy").unwrap_or(false),
        };
        if prof.reasoning_effort.trim().is_empty() {
            prof.reasoning_effort = default_reasoning_effort();
        }
        out.push(prof);
    }
    out
}

impl AiSubConfig {
    /// Loads config per-field from JSON so a single `null` or mistyped field never wipes other
    /// valid fields such as `api_key` or custom `profiles`.
    pub fn load(path: &Path) -> Self {
        let mut cfg = Self::default();
        let Ok(raw) = fs::read_to_string(path) else {
            return cfg;
        };
        let text = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
        let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(text) else {
            return cfg;
        };

        if let Some(v) = json_str(&obj, "target_lang") {
            cfg.target_lang = v;
        }
        if let Some(v) = json_str(&obj, "custom_lang") {
            cfg.custom_lang = v;
        }
        if let Some(v) = json_str(&obj, "output_mode") {
            cfg.output_mode = v;
        }
        if let Some(v) = json_str(&obj, "api_base_url") {
            cfg.api_base_url = v;
        }
        if let Some(v) = json_str(&obj, "api_key") {
            cfg.api_key = v;
        }
        if let Some(v) = json_str(&obj, "model") {
            cfg.model = v;
        }
        if let Some(v) = json_str(&obj, "reasoning_effort") {
            cfg.reasoning_effort = v;
        }
        if let Some(v) = json_bool(&obj, "use_proxy") {
            cfg.use_proxy = v;
        }
        if let Some(v) = json_bool(&obj, "save_next_to_video") {
            cfg.save_next_to_video = v;
        }
        if let Some(v) = json_bool(&obj, "preserve_ass_styles") {
            cfg.preserve_ass_styles = v;
        }
        if let Some(v) = json_str(&obj, "active_profile") {
            cfg.active_profile = v.trim().to_string();
        }
        if obj.contains_key("profiles") {
            cfg.profiles = parse_profiles(obj.get("profiles"));
        }
        if let Some(v) = json_str(&obj, "glossary") {
            cfg.glossary = v;
        }

        if cfg.target_lang.trim().is_empty() {
            cfg.target_lang = default_target_lang();
        }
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
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        fs::write(path, format!("{json}\n"))
    }

    pub fn upsert_profile(&mut self, mut profile: ApiProfile) -> bool {
        let name = profile.name.trim().to_string();
        if name.is_empty() {
            return false;
        }
        profile.name = name.clone();
        if let Some(existing) = self.profiles.iter_mut().find(|p| p.name == name) {
            *existing = profile;
        } else {
            self.profiles.push(profile);
        }
        self.active_profile = name;
        true
    }

    pub fn delete_profile(&mut self, name: &str) -> bool {
        let target = name.trim();
        let before = self.profiles.len();
        self.profiles.retain(|p| p.name != target);
        if self.active_profile == target {
            self.active_profile.clear();
        }
        self.profiles.len() < before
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
    let low = trimmed.to_ascii_lowercase();
    if !(low.starts_with("http://") || low.starts_with("https://")) {
        return None;
    }
    if low.ends_with("/chat/completions") {
        Some(trimmed.to_string())
    } else {
        Some(format!("{trimmed}/chat/completions"))
    }
}

pub fn is_local_endpoint(url: &str) -> bool {
    let low = url.to_ascii_lowercase();
    low.contains("://localhost") || low.contains("://127.0.0.1") || low.contains("://[::1]")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_config_load_save_and_endpoint() {
        let path = std::env::temp_dir().join("mpv_helper_test_ai_sub_cfg.json");
        let _ = fs::remove_file(&path);
        let mut cfg = AiSubConfig {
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
            active_profile: String::new(),
            profiles: Vec::new(),
            glossary: "Frieren=芙莉莲\nHimmel=辛美尔".into(),
        };
        // Default profiles list must be empty (no built-in presets)
        assert!(AiSubConfig::default().profiles.is_empty());
        assert!(cfg.upsert_profile(ApiProfile {
            name: "我的自建接口".into(),
            api_base_url: "https://example.com/v1/".into(),
            api_key: "sk-test-123".into(),
            model: "my-custom-model".into(),
            reasoning_effort: "low".into(),
            use_proxy: true,
        }));
        cfg.save(&path).unwrap();
        let mut loaded = AiSubConfig::load(&path);
        assert_eq!(loaded, cfg);
        assert_eq!(loaded.profiles.len(), 1);
        assert_eq!(loaded.profiles[0].name, "我的自建接口");
        assert_eq!(loaded.active_profile, "我的自建接口");
        assert_eq!(loaded.glossary, "Frieren=芙莉莲\nHimmel=辛美尔");
        assert!(loaded.delete_profile("我的自建接口"));
        assert!(loaded.profiles.is_empty());
        assert!(loaded.active_profile.is_empty());
        assert_eq!(loaded.effective_target_lang(), "粤语");
        assert_eq!(
            build_endpoint_url(&loaded.api_base_url),
            Some("https://example.com/v1/chat/completions".into())
        );
        assert_eq!(
            build_endpoint_url("HTTPS://API.EXAMPLE.COM/v1/"),
            Some("HTTPS://API.EXAMPLE.COM/v1/chat/completions".into())
        );
        assert!(is_local_endpoint("HTTP://LOCALHOST:11434/v1/chat/completions"));
        assert!(is_local_endpoint("http://127.0.0.1:11434/v1/chat/completions"));
        assert!(!is_local_endpoint("https://api.openai.com/v1/chat/completions"));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn test_config_load_resilient_to_null_and_bad_types() {
        let path = std::env::temp_dir().join("mpv_helper_test_ai_sub_nulls.json");
        let _ = fs::remove_file(&path);
        fs::write(
            &path,
            r#"{
                "target_lang": "",
                "model": null,
                "api_key": "sk-keep-me",
                "use_proxy": "yes",
                "preserve_ass_styles": 0,
                "profiles": [
                    {"name": "", "model": "skip-empty"},
                    {"name": "主力", "api_base_url": "https://my.host/v1", "api_key": "k1", "model": "m1"}
                ]
            }"#,
        )
        .unwrap();
        let loaded = AiSubConfig::load(&path);
        assert_eq!(loaded.api_key, "sk-keep-me");
        assert_eq!(loaded.target_lang, "简体中文");
        assert_eq!(loaded.model, "gpt-4o-mini");
        assert!(loaded.use_proxy);
        assert!(!loaded.preserve_ass_styles);
        assert_eq!(loaded.profiles.len(), 1);
        assert_eq!(loaded.profiles[0].name, "主力");
        let _ = fs::remove_file(&path);
    }
}
