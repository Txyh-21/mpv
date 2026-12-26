//! Simplified / Traditional Chinese script detection and OpenCC maximal-forward-matching
//! dictionary converter (zero API calls for S2T / T2S).

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use super::subtitle::SubDoc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZhScript {
    Unknown,
    Simplified,
    Traditional,
    Other,
}

const SC_MARKERS: &[char] = &[
    '这', '个', '们', '说', '为', '时', '对', '没', '还', '从', '现', '样', '经', '过', '开',
    '关', '问', '题', '长', '进', '动', '让', '给', '听', '见', '应', '该', '话', '请', '谢',
    '欢', '难', '头', '写', '认', '识', '记', '选', '东', '车', '门', '间', '无', '爱', '亲',
    '语', '简', '虽', '错', '机', '么', '吗', '谁', '帮', '确',
];

const TC_MARKERS: &[char] = &[
    '這', '個', '們', '說', '為', '時', '對', '沒', '還', '從', '現', '樣', '經', '過', '開',
    '關', '問', '題', '長', '進', '動', '讓', '給', '聽', '見', '應', '該', '話', '請', '謝',
    '歡', '難', '頭', '寫', '認', '識', '記', '選', '東', '車', '門', '間', '無', '愛', '親',
    '語', '簡', '雖', '錯', '機', '麼', '嗎', '誰', '幫', '確',
];

pub fn detect_zh_script(doc: &SubDoc) -> ZhScript {
    if doc.entries.is_empty() {
        return ZhScript::Unknown;
    }

    let (mut sc, mut tc, mut cjk, mut kana, mut latin) = (0usize, 0usize, 0usize, 0usize, 0usize);
    for entry in doc.entries.iter().take(200) {
        for ch in entry.orig_text.chars() {
            let cp = ch as u32;
            if ch.is_ascii_alphabetic() {
                latin += 1;
            } else if (0x4E00..=0x9FFF).contains(&cp) {
                cjk += 1;
                if SC_MARKERS.contains(&ch) {
                    sc += 1;
                } else if TC_MARKERS.contains(&ch) {
                    tc += 1;
                }
            } else if (0x3040..=0x30FF).contains(&cp) {
                kana += 1;
            }
        }
    }

    if kana >= 10 && sc < 2 && tc < 2 {
        return ZhScript::Other;
    }
    if sc >= 2 && sc * 2 >= tc * 3 {
        return ZhScript::Simplified;
    }
    if tc >= 2 && tc * 2 >= sc * 3 {
        return ZhScript::Traditional;
    }
    if latin >= 30 && cjk < 5 {
        return ZhScript::Other;
    }
    ZhScript::Unknown
}

pub fn is_target_simplified(lang: &str) -> bool {
    matches!(lang, "简体中文" | "zh-CN" | "zh-cn" | "zh-Hans" | "zh-hans")
}

pub fn is_target_traditional(lang: &str) -> bool {
    matches!(
        lang,
        "繁体中文" | "繁體中文" | "zh-TW" | "zh-tw" | "zh-Hant" | "zh-hant"
    )
}

/// Returns `Some(want_simplified)` if the subtitle can be converted locally via OpenCC
/// (source is Simplified or Traditional Chinese AND target is Simplified or Traditional Chinese).
pub fn can_use_local_opencc(doc: &SubDoc, target_lang: &str) -> Option<bool> {
    let want_sc = is_target_simplified(target_lang);
    let want_tc = is_target_traditional(target_lang);
    if !want_sc && !want_tc {
        return None;
    }
    match detect_zh_script(doc) {
        ZhScript::Simplified | ZhScript::Traditional => Some(want_sc),
        _ => None,
    }
}

#[derive(Default)]
pub struct OpenccDict {
    map: HashMap<String, String>,
    max_key_bytes: usize,
}

impl OpenccDict {
    pub fn new() -> Self {
        Self::default()
    }

    /// Loads an OpenCC `.txt` dictionary (`key\tval1 val2 ...`). Keeps earlier entries
    /// so loading Phrases before Characters gives phrases priority.
    pub fn load_file(&mut self, path: &Path) -> bool {
        let Ok(raw) = fs::read_to_string(path) else {
            return false;
        };
        let text = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
        for line in text.lines() {
            let trimmed = line.trim_end_matches('\r');
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let Some((key, rest)) = trimmed.split_once('\t') else {
                continue;
            };
            let val = rest.split(' ').next().unwrap_or("");
            if key.is_empty() || val.is_empty() {
                continue;
            }
            if !self.map.contains_key(key) {
                self.max_key_bytes = self.max_key_bytes.max(key.len());
                self.map.insert(key.to_string(), val.to_string());
            }
        }
        true
    }

    pub fn convert(&self, input: &str) -> String {
        if self.map.is_empty() || input.is_empty() {
            return input.to_string();
        }
        let mut out = String::with_capacity(input.len());
        let mut ends: Vec<usize> = Vec::with_capacity(32);
        let mut pos = 0;
        let len = input.len();

        while pos < len {
            let tail = &input[pos..];
            // Collect UTF-8 char end offsets up to max_key_bytes (no fixed 32-char cap)
            ends.clear();
            for (rel_idx, ch) in tail.char_indices() {
                let end = rel_idx + ch.len_utf8();
                if end > self.max_key_bytes {
                    break;
                }
                ends.push(end);
            }

            let mut matched = None;
            for &end in ends.iter().rev() {
                if let Some(val) = self.map.get(&tail[..end]) {
                    matched = Some((val.as_str(), end));
                    break;
                }
            }

            if let Some((val, consumed)) = matched {
                out.push_str(val);
                pos += consumed;
            } else {
                let ch = tail.chars().next().unwrap();
                out.push(ch);
                pos += ch.len_utf8();
            }
        }
        out
    }

    pub fn convert_doc(&self, doc: &mut SubDoc) {
        for entry in &mut doc.entries {
            entry.trans_text = Some(self.convert(&entry.orig_text));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_detect_and_opencc_maximal_match() {
        let srt = "1\n00:00:01,000 --> 00:00:03,000\n这个软件非常方便，我们现在开始测试。\n";
        let mut doc = SubDoc::parse_bytes(srt.as_bytes(), Some("sc.srt")).unwrap();
        assert_eq!(detect_zh_script(&doc), ZhScript::Simplified);
        assert_eq!(can_use_local_opencc(&doc, "繁体中文"), Some(false));
        assert_eq!(can_use_local_opencc(&doc, "英语"), None);

        let long_key = "a".repeat(40);
        let dict_file = std::env::temp_dir().join("mpv_helper_test_opencc.txt");
        fs::write(
            &dict_file,
            format!("软件\t軟體\n软\t軟\n这\t這\n个\t個\n{long_key}\tLONG_MATCH\n"),
        )
        .unwrap();
        let mut dict = OpenccDict::new();
        assert!(dict.load_file(&dict_file));
        assert_eq!(dict.convert("这个软件"), "這個軟體");
        assert_eq!(dict.convert(&long_key), "LONG_MATCH");
        dict.convert_doc(&mut doc);
        assert!(doc.entries[0].trans_text.as_deref().unwrap().starts_with("這個軟體"));
        let _ = fs::remove_file(&dict_file);
    }
}
