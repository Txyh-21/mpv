//! OpenAI-compatible Chat Completions request builder, numbered subtitle response applier,
//! SSE chunk / non-streaming response parser, and connection test verifier.

use serde_json::{json, Value};

use super::subtitle::SubDoc;

pub fn normalize_reasoning_effort(effort: &str) -> Option<&'static str> {
    let e = effort.trim();
    if e.eq_ignore_ascii_case("off") || e.eq_ignore_ascii_case("none") {
        Some("none")
    } else if e.eq_ignore_ascii_case("low") {
        Some("low")
    } else if e.eq_ignore_ascii_case("medium") {
        Some("medium")
    } else if e.eq_ignore_ascii_case("high") {
        Some("high")
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
pub fn build_request_json(
    doc: &SubDoc,
    start_idx: usize,
    end_idx: usize,
    video_title: &str,
    target_lang: &str,
    model: &str,
    reasoning_effort: &str,
    glossary: &str,
    stream: bool,
    context_count: usize,
) -> Option<String> {
    if start_idx >= doc.entries.len() || start_idx >= end_idx {
        return None;
    }
    let end = end_idx.min(doc.entries.len());
    let lang = if target_lang.trim().is_empty() {
        "简体中文"
    } else {
        target_lang.trim()
    };

    let mut sys_prompt = format!(
        "你是一位专业影视字幕翻译专家。请将用户提供的全部字幕准确、自然、连贯地翻译为【{lang}】。\n"
    );
    if !video_title.trim().is_empty() {
        sys_prompt.push_str(&format!(
            "当前视频名称/标题：《{}》（请结合片名/剧名准确对照专有名词、人名、地名、作品术语与人物称呼）。\n",
            video_title.trim()
        ));
    }
    sys_prompt.push_str(
        "严格要求：\n\
         1. 结合整部字幕完整上下文保持语义连贯、称呼统一、口语自然。\n\
         2. 每条字幕以 [编号] 开头，输出必须严格保留相同的 [编号] 一一对应，禁止合并、遗漏或增删编号。\n\
         3. 如果某条原字幕包含多行，在译文中用 `\\n`（字面反斜杠加n）表示换行，保持每条编号占单独一行。\n\
         4. 只输出翻译后的 [编号] 字幕行，不要输出任何解释、开场白或 Markdown 代码块标记。",
    );
    let clean_glossary = glossary.trim();
    if !clean_glossary.is_empty() {
        sys_prompt.push_str("\n\n用户自定义术语对照与翻译要求（请严格遵守）：\n");
        sys_prompt.push_str(clean_glossary);
    }

    let mut user_prompt = String::new();
    if start_idx > 0 && context_count > 0 {
        let ctx_start = start_idx.saturating_sub(context_count);
        user_prompt.push_str("以下是前文已翻译的上下文（仅供参考，请勿重复输出这些编号）：\n");
        for e in &doc.entries[ctx_start..start_idx] {
            let text = e
                .trans_text
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(&e.orig_text);
            push_numbered_line(&mut user_prompt, e.id, text);
        }
        user_prompt.push_str("\n请从下面开始继续翻译：\n");
    }
    for e in &doc.entries[start_idx..end] {
        push_numbered_line(&mut user_prompt, e.id, &e.orig_text);
    }

    let model_name = if model.trim().is_empty() {
        "gpt-4o-mini"
    } else {
        model.trim()
    };
    let norm_effort = normalize_reasoning_effort(reasoning_effort);
    let thinking_active = norm_effort.is_some_and(|e| e != "none");

    let mut obj = serde_json::Map::new();
    obj.insert("model".into(), json!(model_name));
    obj.insert("stream".into(), json!(stream));
    if let Some(eff) = norm_effort {
        obj.insert("reasoning_effort".into(), json!(eff));
    }
    if !thinking_active {
        obj.insert("temperature".into(), json!(0.3));
    }
    obj.insert(
        "messages".into(),
        json!([
            {"role": "system", "content": sys_prompt},
            {"role": "user", "content": user_prompt}
        ]),
    );
    serde_json::to_string(&Value::Object(obj)).ok()
}

fn push_numbered_line(out: &mut String, id: usize, text: &str) {
    use std::fmt::Write;
    let _ = write!(out, "[{id}] ");
    for ch in text.chars() {
        match ch {
            '\n' => out.push_str("\\n"),
            '\r' => {}
            _ => out.push(ch),
        }
    }
    out.push('\n');
}

pub fn build_test_request_json(model: &str, reasoning_effort: &str) -> String {
    let model_name = if model.trim().is_empty() {
        "gpt-4o-mini"
    } else {
        model.trim()
    };
    let mut obj = serde_json::Map::new();
    obj.insert("model".into(), json!(model_name));
    obj.insert("stream".into(), json!(false));
    if let Some(eff) = normalize_reasoning_effort(reasoning_effort) {
        obj.insert("reasoning_effort".into(), json!(eff));
    }
    obj.insert(
        "messages".into(),
        json!([{"role": "user", "content": "please answer success"}]),
    );
    serde_json::to_string(&Value::Object(obj)).unwrap_or_default()
}

pub fn check_test_reply(reply: &str) -> bool {
    let low = reply.to_ascii_lowercase();
    if low.trim().is_empty() || low.contains("failed") {
        return false;
    }
    low.contains("success")
}

pub fn clean_test_reply(raw: &str) -> String {
    const MAX_BYTES: usize = 200;
    let cleaned = raw.replace("&nbsp;", " ");
    let mut out = String::new();
    for part in cleaned.split_whitespace() {
        if !out.is_empty() {
            if out.len() + 1 > MAX_BYTES {
                break;
            }
            out.push(' ');
        }
        let rem = MAX_BYTES.saturating_sub(out.len());
        if part.len() <= rem {
            out.push_str(part);
        } else {
            // Truncate safely on a UTF-8 char boundary so a single huge token cannot overflow the label
            let mut cut = 0usize;
            for (idx, ch) in part.char_indices() {
                if idx + ch.len_utf8() > rem {
                    break;
                }
                cut = idx + ch.len_utf8();
            }
            out.push_str(&part[..cut]);
            break;
        }
    }
    out
}

fn unescape_literal_newlines(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(&n) = chars.peek() {
                if n == 'n' || n == 'N' {
                    chars.next();
                    out.push('\n');
                    continue;
                }
            }
        }
        out.push(c);
    }
    out
}

fn commit_entry(doc: &mut SubDoc, id: usize, val: &str) -> bool {
    if id < 1 || id > doc.entries.len() || val.is_empty() {
        return false;
    }
    doc.entries[id - 1].trans_text = Some(unescape_literal_newlines(val));
    true
}

/// Applies `[1] translated text` lines into `doc.entries`. Returns count applied.
pub fn apply_numbered_translations(doc: &mut SubDoc, ai_text: &str) -> usize {
    let mut applied = 0usize;
    let mut cur_id = 0usize;
    let mut cur_val = String::new();

    for raw_line in ai_text.split('\n') {
        let s = raw_line.trim_end_matches('\r').trim_start_matches([' ', '\t']);
        if s.starts_with("```") {
            continue;
        }

        let parsed = s.strip_prefix('[').and_then(|rest| {
            let digits_end = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
            if digits_end == 0 {
                return None;
            }
            let after_num = &rest[digits_end..];
            let after_bracket = after_num.strip_prefix(']')?;
            let id = rest[..digits_end].parse::<usize>().ok()?;
            let content = after_bracket.trim_start_matches([' ', '\t', ':']);
            Some((id, content))
        });

        if let Some((id, content)) = parsed {
            if commit_entry(doc, cur_id, &cur_val) {
                applied += 1;
            }
            cur_val.clear();
            if id >= 1 && id <= doc.entries.len() {
                cur_id = id;
                cur_val.push_str(content);
            } else {
                // Out-of-range numbered line: drop instead of appending to the previous subtitle
                cur_id = 0;
            }
        } else if cur_id >= 1 && !s.is_empty() {
            if !cur_val.is_empty() {
                cur_val.push('\n');
            }
            cur_val.push_str(s);
        }
    }

    if commit_entry(doc, cur_id, &cur_val) {
        applied += 1;
    }
    applied
}

/// Parses a single OpenAI SSE `data: {...}` line, appending delta content to `delta_out`
/// and updating `finish_reason` if present.
pub fn parse_sse_chunk(
    line: &str,
    delta_out: &mut String,
    finish_reason: &mut Option<String>,
) -> bool {
    let trimmed = line.trim();
    let payload = trimmed
        .strip_prefix("data:")
        .map(|s| s.trim())
        .unwrap_or(trimmed);
    if payload.is_empty() || payload == "[DONE]" {
        return false;
    }
    let Ok(v) = serde_json::from_str::<Value>(payload) else {
        return false;
    };
    let choice = v.get("choices").and_then(|c| c.get(0));
    if let Some(fr) = choice
        .and_then(|c| c.get("finish_reason"))
        .and_then(|f| f.as_str())
        .filter(|s| !s.is_empty())
    {
        *finish_reason = Some(fr.to_string());
    }
    if let Some(content) = choice
        .and_then(|c| c.get("delta"))
        .and_then(|d| d.get("content"))
        .and_then(|s| s.as_str())
    {
        delta_out.push_str(content);
        return true;
    }
    false
}

/// Parses a non-streaming OpenAI Chat Completions JSON response.
pub fn parse_chat_response(
    json_body: &str,
    content_out: &mut String,
    finish_reason: &mut Option<String>,
) -> bool {
    let Ok(v) = serde_json::from_str::<Value>(json_body) else {
        return false;
    };
    let choice = v.get("choices").and_then(|c| c.get(0));
    if let Some(fr) = choice
        .and_then(|c| c.get("finish_reason"))
        .and_then(|f| f.as_str())
        .filter(|s| !s.is_empty())
    {
        *finish_reason = Some(fr.to_string());
    }
    let content = choice
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(|s| s.as_str())
        .or_else(|| v.get("content").and_then(|s| s.as_str()));
    if let Some(s) = content {
        content_out.push_str(s);
        return true;
    }
    false
}

pub fn count_numbered_lines(s: &str) -> usize {
    s.split('\n')
        .filter(|l| {
            let t = l.trim_start_matches([' ', '\t']);
            t.starts_with('[') && t.as_bytes().get(1).is_some_and(|b| b.is_ascii_digit())
        })
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_prompt_sse_and_numbered_apply() {
        let srt = "1\n00:00:01,000 --> 00:00:03,000\nHello\n\n2\n00:00:04,000 --> 00:00:06,000\nLine A\nLine B\n";
        let mut doc = SubDoc::parse_bytes(srt.as_bytes(), Some("a.srt")).unwrap();
        let req = build_request_json(
            &doc,
            0,
            2,
            "My Movie",
            "简体中文",
            "gpt-4o-mini",
            "low",
            "Stark=斯塔克",
            true,
            0,
        )
        .unwrap();
        let parsed: Value = serde_json::from_str(&req).unwrap();
        assert_eq!(parsed["reasoning_effort"], "low");
        assert!(parsed.get("temperature").is_none()); // thinking active omits temperature
        assert!(parsed["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("Stark=斯塔克"));

        let mut delta = String::new();
        let mut fr = None;
        assert!(parse_sse_chunk(
            r#"data: {"choices":[{"delta":{"content":"[1] 你好\n[2] 第一行\\n第二行\n[99999] 越界幻觉"},"finish_reason":"stop"}]}"#,
            &mut delta,
            &mut fr
        ));
        assert_eq!(fr.as_deref(), Some("stop"));
        let n = apply_numbered_translations(&mut doc, &delta);
        assert_eq!(n, 2);
        assert_eq!(doc.entries[0].trans_text.as_deref(), Some("你好"));
        assert_eq!(doc.entries[1].trans_text.as_deref(), Some("第一行\n第二行"));
        assert_eq!(doc.first_missing_index(), 2);

        assert!(check_test_reply("Success!"));
        assert!(!check_test_reply("failed to connect"));
        assert!(!check_test_reply(""));

        let huge_zh = "测".repeat(120); // 360 bytes without spaces
        let cleaned = clean_test_reply(&huge_zh);
        assert!(cleaned.len() <= 200);
        assert!(cleaned.chars().all(|c| c == '测'));
    }
}
