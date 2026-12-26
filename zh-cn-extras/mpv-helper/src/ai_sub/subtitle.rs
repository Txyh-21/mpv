//! Subtitle parsing (SRT, ASS/SSA, WebVTT with UTF-8 BOM and UTF-16LE/BE support),
//! atomic UTF-8 BOM writer (pure or bilingual), and timestamp lookup.

use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubFormat {
    Srt,
    Ass,
    Vtt,
}

#[derive(Debug, Clone)]
pub struct SubEntry {
    pub id: usize, // 1-based index for AI numbering
    pub start_ms: i64,
    pub end_ms: i64,
    pub prefix: String, // ASS "Dialogue: ...," or SRT/VTT timestamp line
    pub leading_tags: Option<String>,
    pub orig_text: String,
    pub trans_text: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SubDoc {
    pub fmt: SubFormat,
    pub header: String,
    pub entries: Vec<SubEntry>,
}

const DEFAULT_ASS_HEADER: &str = "\
[Script Info]\n\
ScriptType: v4.00+\n\
PlayResX: 1920\n\
PlayResY: 1080\n\
\n\
[V4+ Styles]\n\
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n\
Style: Default,Microsoft YaHei,54,&H00FFFFFF,&H000000FF,&H00000000,&H64000000,0,0,0,0,100,100,0,0,1,2,1,2,30,30,36,1\n\
\n\
[Events]\n\
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n";

fn decode_utf16(raw: &[u8], little_endian: bool) -> String {
    let units: Vec<u16> = raw[2..]
        .chunks_exact(2)
        .map(|c| {
            if little_endian {
                u16::from_le_bytes([c[0], c[1]])
            } else {
                u16::from_be_bytes([c[0], c[1]])
            }
        })
        .collect();
    String::from_utf16_lossy(&units)
}

fn decode_raw_subtitle_bytes(raw: &[u8]) -> String {
    if raw.starts_with(&[0xEF, 0xBB, 0xBF]) {
        String::from_utf8_lossy(&raw[3..]).into_owned()
    } else if raw.starts_with(&[0xFF, 0xFE]) {
        decode_utf16(raw, true)
    } else if raw.starts_with(&[0xFE, 0xFF]) {
        decode_utf16(raw, false)
    } else {
        String::from_utf8_lossy(raw).into_owned()
    }
}

pub fn parse_timecode_ms(s: &str) -> i64 {
    let bytes = s.trim_start().as_bytes();
    let mut i = 0;
    let mut nums = [0i64; 3];
    let mut ncount = 0usize;

    while i < bytes.len() && ncount < 3 {
        if !bytes[i].is_ascii_digit() {
            break;
        }
        let mut v = 0i64;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            v = v.saturating_mul(10).saturating_add((bytes[i] - b'0') as i64);
            i += 1;
        }
        nums[ncount] = v;
        ncount += 1;
        if i < bytes.len() && bytes[i] == b':' {
            i += 1;
        } else {
            break;
        }
    }

    let mut frac_ms = 0i64;
    if i < bytes.len() && (bytes[i] == b'.' || bytes[i] == b',') {
        i += 1;
        let mut digits = 0;
        let mut f = 0i64;
        while i < bytes.len() && bytes[i].is_ascii_digit() && digits < 3 {
            f = f.saturating_mul(10).saturating_add((bytes[i] - b'0') as i64);
            digits += 1;
            i += 1;
        }
        frac_ms = match digits {
            1 => f.saturating_mul(100),
            2 => f.saturating_mul(10), // ASS centiseconds
            _ => f,
        };
    }

    let secs = match ncount {
        3 => nums[0]
            .saturating_mul(3600)
            .saturating_add(nums[1].saturating_mul(60))
            .saturating_add(nums[2]),
        2 => nums[0].saturating_mul(60).saturating_add(nums[1]),
        1 => nums[0],
        _ => return 0,
    };
    secs.saturating_mul(1000).saturating_add(frac_ms)
}

/// Strips inline ASS `{...}` override blocks and extracts any leading override blocks.
fn extract_ass_text(raw: &str) -> (Option<String>, String) {
    let mut rest = raw;
    let mut lead = String::new();
    while rest.starts_with('{') {
        if let Some(end) = rest.find('}') {
            lead.push_str(&rest[..=end]);
            rest = &rest[end + 1..];
        } else {
            break;
        }
    }

    let mut plain = String::with_capacity(rest.len());
    let mut chars = rest.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        if ch == '{' {
            if let Some(rel_end) = rest[idx..].find('}') {
                let target = idx + rel_end;
                while let Some(&(next_i, _)) = chars.peek() {
                    chars.next();
                    if next_i == target {
                        break;
                    }
                }
                continue;
            }
        }
        if ch == '\\' {
            if let Some(&(_, next_ch)) = chars.peek() {
                match next_ch {
                    'N' | 'n' => {
                        chars.next();
                        plain.push('\n');
                        continue;
                    }
                    'h' => {
                        chars.next();
                        plain.push(' ');
                        continue;
                    }
                    _ => {}
                }
            }
        }
        plain.push(ch);
    }

    let leading = if lead.is_empty() { None } else { Some(lead) };
    (leading, plain)
}

fn strip_simple_html_tags(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(lt) = rest.find('<') {
        out.push_str(&rest[..lt]);
        if let Some(gt) = rest[lt..].find('>') {
            rest = &rest[lt + gt + 1..];
        } else {
            out.push_str(&rest[lt..]);
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn parse_ass(text: &str) -> Option<SubDoc> {
    let mut header = String::new();
    let mut entries = Vec::new();
    let mut in_events = false;
    let mut seen_dialogue = false;

    for raw_line in text.split('\n') {
        let line = raw_line.trim_end_matches('\r');
        if line.starts_with("[Events]") {
            in_events = true;
            if !seen_dialogue {
                header.push_str(line);
                header.push('\n');
            }
        } else if in_events && line.starts_with("Dialogue:") {
            seen_dialogue = true;
            // Find 9th comma separating Effect and Text
            let mut comma_positions = [0usize; 9];
            let mut count = 0usize;
            for (idx, b) in line.bytes().enumerate() {
                if b == b',' {
                    comma_positions[count] = idx;
                    count += 1;
                    if count == 9 {
                        break;
                    }
                }
            }
            if count == 9 {
                let start_ms = parse_timecode_ms(&line[comma_positions[0] + 1..comma_positions[1]]);
                let end_ms = parse_timecode_ms(&line[comma_positions[1] + 1..comma_positions[2]]);
                let split_at = comma_positions[8] + 1;
                let prefix = line[..split_at].to_string();
                let raw_body = &line[split_at..];
                let (leading_tags, plain) = extract_ass_text(raw_body);
                if !plain.trim().is_empty() {
                    let id = entries.len() + 1;
                    entries.push(SubEntry {
                        id,
                        start_ms,
                        end_ms: end_ms.max(start_ms),
                        prefix,
                        leading_tags,
                        orig_text: plain,
                        trans_text: None,
                    });
                }
            }
        } else if !seen_dialogue {
            header.push_str(line);
            header.push('\n');
        }
    }

    if entries.is_empty() {
        None
    } else {
        Some(SubDoc {
            fmt: SubFormat::Ass,
            header,
            entries,
        })
    }
}

fn parse_srt_or_vtt(text: &str, is_vtt: bool) -> Option<SubDoc> {
    let mut entries = Vec::new();
    let mut lines = text.split('\n').peekable();

    while lines.peek().is_some() {
        // Skip blank lines
        while let Some(&l) = lines.peek() {
            if l.trim_end_matches('\r').is_empty() {
                lines.next();
            } else {
                break;
            }
        }

        let mut ts_line: Option<String> = None;
        let mut body = String::new();
        for raw_line in lines.by_ref() {
            let line = raw_line.trim_end_matches('\r');
            if line.is_empty() {
                break;
            }
            if ts_line.is_none() {
                if line.contains("-->") {
                    ts_line = Some(line.to_string());
                }
            } else {
                if !body.is_empty() {
                    body.push('\n');
                }
                body.push_str(&strip_simple_html_tags(line));
            }
        }

        if let Some(ts) = ts_line {
            if !body.trim().is_empty() {
                let (start_ms, end_ms) = if let Some((l, r)) = ts.split_once("-->") {
                    (parse_timecode_ms(l), parse_timecode_ms(r))
                } else {
                    (0, 0)
                };
                let id = entries.len() + 1;
                entries.push(SubEntry {
                    id,
                    start_ms,
                    end_ms: end_ms.max(start_ms),
                    prefix: ts,
                    leading_tags: None,
                    orig_text: body,
                    trans_text: None,
                });
            }
        }
    }

    if entries.is_empty() {
        None
    } else {
        Some(SubDoc {
            fmt: if is_vtt { SubFormat::Vtt } else { SubFormat::Srt },
            header: if is_vtt {
                "WEBVTT\n\n".into()
            } else {
                String::new()
            },
            entries,
        })
    }
}

impl SubDoc {
    pub fn parse_bytes(raw: &[u8], filename_hint: Option<&str>) -> Option<Self> {
        if raw.is_empty() {
            return None;
        }
        let text = decode_raw_subtitle_bytes(raw);
        let hint_low = filename_hint.map(|s| s.to_ascii_lowercase());
        let hint_ass = hint_low
            .as_deref()
            .is_some_and(|n| n.ends_with(".ass") || n.ends_with(".ssa"));
        let hint_vtt = hint_low.as_deref().is_some_and(|n| n.ends_with(".vtt"));
        let hint_srt = hint_low.as_deref().is_some_and(|n| n.ends_with(".srt"));

        let has_ass_header = text.contains("[Events]") || text.contains("[Script Info]");
        let is_ass = if hint_ass {
            true
        } else if hint_srt || hint_vtt {
            has_ass_header
        } else {
            has_ass_header
                || (!text.contains("-->")
                    && text
                        .lines()
                        .any(|l| l.trim_start().starts_with("Dialogue:")))
        };
        let is_vtt = !is_ass && (hint_vtt || text.starts_with("WEBVTT"));

        if is_ass {
            parse_ass(&text)
        } else {
            parse_srt_or_vtt(&text, is_vtt)
        }
    }

    pub fn write_to_path(
        &self,
        out_path: &Path,
        bilingual: bool,
        preserve_ass_styles: bool,
    ) -> io::Result<()> {
        if let Some(parent) = out_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let file = File::create(out_path)?;
        let mut w = BufWriter::new(file);
        // UTF-8 BOM for Windows tools & players
        w.write_all(&[0xEF, 0xBB, 0xBF])?;

        match self.fmt {
            SubFormat::Ass => {
                if preserve_ass_styles && !self.header.is_empty() {
                    w.write_all(self.header.as_bytes())?;
                } else {
                    w.write_all(DEFAULT_ASS_HEADER.as_bytes())?;
                }
                for e in &self.entries {
                    let tr = e
                        .trans_text
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&e.orig_text);
                    w.write_all(e.prefix.as_bytes())?;
                    if preserve_ass_styles {
                        if let Some(tags) = &e.leading_tags {
                            w.write_all(tags.as_bytes())?;
                        }
                    }
                    write_ass_newlines(&mut w, tr)?;
                    if bilingual && !e.orig_text.is_empty() && tr != e.orig_text {
                        w.write_all(b"\\N{\\fs36\\alpha&H40&}")?;
                        write_ass_newlines(&mut w, &e.orig_text)?;
                    }
                    w.write_all(b"\n")?;
                }
            }
            SubFormat::Srt | SubFormat::Vtt => {
                if self.fmt == SubFormat::Vtt {
                    w.write_all(b"WEBVTT\n\n")?;
                }
                for (idx, e) in self.entries.iter().enumerate() {
                    let tr = e
                        .trans_text
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&e.orig_text);
                    if self.fmt == SubFormat::Srt {
                        writeln!(w, "{}", idx + 1)?;
                    }
                    writeln!(w, "{}", e.prefix)?;
                    w.write_all(tr.as_bytes())?;
                    if bilingual && !e.orig_text.is_empty() && tr != e.orig_text {
                        w.write_all(b"\n")?;
                        w.write_all(e.orig_text.as_bytes())?;
                    }
                    w.write_all(b"\n\n")?;
                }
            }
        }

        w.flush()
    }

    pub fn write_atomic(
        &self,
        out_path: &Path,
        bilingual: bool,
        preserve_ass_styles: bool,
    ) -> io::Result<()> {
        let mut tmp_name = out_path.file_name().unwrap_or_default().to_os_string();
        tmp_name.push(".part");
        let tmp_path = out_path.with_file_name(tmp_name);
        self.write_to_path(&tmp_path, bilingual, preserve_ass_styles)?;

        #[cfg(windows)]
        {
            if crate::win32::replace_file_atomic(&tmp_path, out_path).is_ok() {
                return Ok(());
            }
            let _ = fs::remove_file(&tmp_path);
            return self.write_to_path(out_path, bilingual, preserve_ass_styles);
        }

        #[cfg(not(windows))]
        {
            fs::rename(&tmp_path, out_path)
        }
    }

    pub fn first_missing_index(&self) -> usize {
        self.entries
            .iter()
            .position(|e| e.trans_text.as_deref().is_none_or(|s| s.is_empty()))
            .unwrap_or(self.entries.len())
    }

    pub fn find_index_at_time(&self, pos_ms: i64) -> usize {
        if self.entries.is_empty() {
            return 0;
        }
        let pos = pos_ms.max(0);
        for (i, e) in self.entries.iter().enumerate() {
            if (pos >= e.start_ms && pos <= e.end_ms) || e.start_ms >= pos {
                return i;
            }
        }
        self.entries.len() - 1
    }
}

fn write_ass_newlines<W: Write>(w: &mut W, s: &str) -> io::Result<()> {
    for (idx, part) in s.split('\n').enumerate() {
        if idx > 0 {
            w.write_all(b"\\N")?;
        }
        for seg in part.split('\r') {
            if !seg.is_empty() {
                w.write_all(seg.as_bytes())?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_srt_parse_and_write() {
        let srt = "1\r\n00:00:01,500 --> 00:00:04,200\r\n<i>Hello</i>\r\nWorld\r\n\r\n\
                   2\r\n00:00:05,000 --> 00:00:08,000\r\nSecond line\r\n";
        let mut doc = SubDoc::parse_bytes(srt.as_bytes(), Some("a.srt")).unwrap();
        assert_eq!(doc.fmt, SubFormat::Srt);
        assert_eq!(doc.entries.len(), 2);
        assert_eq!(doc.entries[0].start_ms, 1500);
        assert_eq!(doc.entries[0].end_ms, 4200);
        assert_eq!(doc.entries[0].orig_text, "Hello\nWorld");
        assert_eq!(doc.find_index_at_time(2000), 0);
        assert_eq!(doc.find_index_at_time(6000), 1);

        doc.entries[0].trans_text = Some("你好\n世界".into());
        let out = std::env::temp_dir().join("mpv_helper_test_sub.srt");
        doc.write_atomic(&out, true, true).unwrap();
        let written = fs::read_to_string(&out).unwrap();
        assert!(written.starts_with('\u{feff}'));
        assert!(written.contains("你好\n世界\nHello\nWorld"));
        let _ = fs::remove_file(&out);
    }

    #[test]
    fn test_srt_containing_dialogue_literal_not_misclassified_as_ass() {
        let srt = "1\n00:00:01,000 --> 00:00:03,000\nDialogue: this is a movie quote!\n";
        let doc = SubDoc::parse_bytes(srt.as_bytes(), Some("quote.srt")).unwrap();
        assert_eq!(doc.fmt, SubFormat::Srt);
        assert_eq!(doc.entries.len(), 1);
        assert_eq!(doc.entries[0].orig_text, "Dialogue: this is a movie quote!");

        // Even without filename hint, presence of `-->` without `[Events]` stays SRT
        let doc2 = SubDoc::parse_bytes(srt.as_bytes(), None).unwrap();
        assert_eq!(doc2.fmt, SubFormat::Srt);
    }

    #[test]
    fn test_parse_timecode_ms_overflow_safe() {
        let huge = parse_timecode_ms("99999999999999999999:00:00,000");
        assert_eq!(huge, i64::MAX);
    }

    #[test]
    fn test_ass_parse_preserves_leading_tags() {
        let ass = "[Script Info]\nTitle: Test\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
                   Dialogue: 0,0:00:10.50,0:00:14.00,Default,,0,0,0,,{\\an8}Hello\\N{\\i1}World{\\i0}\n";
        let doc = SubDoc::parse_bytes(ass.as_bytes(), Some("test.ass")).unwrap();
        assert_eq!(doc.fmt, SubFormat::Ass);
        assert_eq!(doc.entries.len(), 1);
        assert_eq!(doc.entries[0].start_ms, 10500);
        assert_eq!(doc.entries[0].end_ms, 14000);
        assert_eq!(doc.entries[0].leading_tags.as_deref(), Some("{\\an8}"));
        assert_eq!(doc.entries[0].orig_text, "Hello\nWorld");
    }
}
