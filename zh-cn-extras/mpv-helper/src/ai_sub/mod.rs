//! AI subtitle translation & local OpenCC conversion subcommand (`mpv-helper.exe ai-sub`).

pub mod config;
#[cfg(windows)]
mod gui;
#[cfg(windows)]
mod http;
pub mod opencc;
pub mod openai;
pub mod subtitle;

#[cfg(windows)]
mod runner {
    use std::fs::{self, File};
    use std::io::Write;
    use std::path::{Path, PathBuf};

    use crate::win32::{parse_owner_hwnd, write_stdout_utf8};

    use super::config::{build_endpoint_url, is_local_endpoint, AiSubConfig};
    use super::gui::run_gui;
    use super::http::{
        chat_request, emit_error, emit_progress, write_progress_file_atomic, StreamFlushCtx,
    };
    use super::opencc::{can_use_local_opencc, OpenccDict};
    use super::openai::{apply_numbered_translations, build_request_json};
    use super::subtitle::SubDoc;

    fn save_preview_cache(cache_path: &Path, doc: &SubDoc) {
        if let Some(parent) = cache_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            let _ = fs::create_dir_all(parent);
        }
        let Ok(mut fp) = File::create(cache_path) else {
            return;
        };
        for e in &doc.entries {
            let Some(t) = e.trans_text.as_deref().filter(|s| !s.is_empty()) else {
                continue;
            };
            let escaped = t.replace('\r', "").replace('\n', "\\n");
            let _ = writeln!(fp, "[{}] {escaped}", e.id);
        }
    }

    fn try_local_opencc(
        doc: &mut SubDoc,
        target_lang: &str,
        dict_dir: &Path,
        out_path: &Path,
        bilingual: bool,
        preserve_ass: bool,
    ) -> Option<Result<(), String>> {
        let want_sc = can_use_local_opencc(doc, target_lang)?;
        let (phrases, chars) = if want_sc {
            ("TSPhrases.txt", "TSCharacters.txt")
        } else {
            ("STPhrases.txt", "STCharacters.txt")
        };

        let mut dict = OpenccDict::new();
        let ok1 = dict.load_file(&dict_dir.join(phrases));
        let ok2 = dict.load_file(&dict_dir.join(chars));
        if !ok1 && !ok2 {
            return Some(Err(format!(
                "未找到本地 OpenCC 简繁词库目录：{}",
                dict_dir.display()
            )));
        }

        emit_progress(
            50,
            if want_sc {
                "正在使用本地 OpenCC 词库繁转简..."
            } else {
                "正在使用本地 OpenCC 词库简转繁..."
            },
        );
        dict.convert_doc(doc);

        if doc
            .write_to_path(out_path, bilingual, preserve_ass)
            .is_err()
        {
            return Some(Err("写入转换后的字幕文件失败".into()));
        }
        emit_progress(
            100,
            if want_sc {
                "本地词库繁转简完成"
            } else {
                "本地词库简转繁完成"
            },
        );
        Some(Ok(()))
    }

    #[allow(clippy::too_many_arguments)]
    fn run_translate(
        config_path: &Path,
        input_path: &Path,
        output_path: &Path,
        video_title: &str,
        dict_dir: &Path,
        window_mode: bool,
        window_ms: i64,
        window_before: usize,
        window_after: usize,
        cache_path: Option<&Path>,
        progress_file: Option<&Path>,
    ) -> i32 {
        let cfg = AiSubConfig::load(config_path);
        let target_lang = cfg.effective_target_lang().to_string();
        let bilingual = cfg.is_bilingual();

        let Ok(raw) = fs::read(input_path) else {
            emit_error("无法读取待翻译的字幕文件");
            return 1;
        };
        let hint = input_path.to_str();
        let Some(mut doc) = SubDoc::parse_bytes(&raw, hint) else {
            emit_error("字幕解析失败或没有可翻译的对白条目");
            return 1;
        };
        if doc.entries.is_empty() {
            emit_error("字幕解析失败或没有可翻译的对白条目");
            return 1;
        }
        if let Some(parent) = output_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            let _ = fs::create_dir_all(parent);
        }

        // 1. Local OpenCC fast path (zero API)
        if window_mode {
            if can_use_local_opencc(&doc, &target_lang).is_some() {
                write_stdout_utf8("LOCAL_FAST\n");
                return 0;
            }
            if doc.entries.len() <= 20 {
                write_stdout_utf8("SKIP_SHORT\n");
                return 0;
            }
        } else if let Some(res) = try_local_opencc(
            &mut doc,
            &target_lang,
            dict_dir,
            output_path,
            bilingual,
            cfg.preserve_ass_styles,
        ) {
            return match res {
                Ok(()) => {
                    write_stdout_utf8(&format!("DONE\t{}\n", output_path.display()));
                    0
                }
                Err(e) => {
                    emit_error(&e);
                    1
                }
            };
        }

        // 2. Endpoint & API Key check
        let Some(endpoint) = build_endpoint_url(&cfg.api_base_url) else {
            emit_error("API Base URL 无效");
            return 1;
        };
        if cfg.api_key.is_empty() && !is_local_endpoint(&endpoint) {
            write_stdout_utf8("NEED_CONFIG\n");
            return 3;
        }

        // 2a. Lookahead preview window mode
        if window_mode {
            if let Some(cp) = cache_path {
                if let Ok(cached) = fs::read_to_string(cp) {
                    apply_numbered_translations(&mut doc, &cached);
                }
            }

            let center = doc.find_index_at_time(window_ms);
            let lo = center.saturating_sub(window_before);
            let hi = (center + window_after + 1).min(doc.entries.len());

            let mut req_lo = lo;
            while req_lo < hi
                && doc.entries[req_lo]
                    .trans_text
                    .as_deref()
                    .is_some_and(|s| !s.is_empty())
            {
                req_lo += 1;
            }

            if req_lo < hi {
                let Some(req_json) = build_request_json(
                    &doc,
                    req_lo,
                    hi,
                    video_title,
                    &target_lang,
                    &cfg.model,
                    &cfg.reasoning_effort,
                    &cfg.glossary,
                    true,
                    5,
                ) else {
                    emit_error("构造预览翻译请求失败");
                    return 1;
                };
                match chat_request(
                    &endpoint,
                    &cfg.api_key,
                    cfg.use_proxy,
                    &req_json,
                    hi - req_lo,
                    0,
                    None,
                ) {
                    Ok(resp) => {
                        apply_numbered_translations(&mut doc, &resp.content);
                        if let Some(cp) = cache_path {
                            save_preview_cache(cp, &doc);
                        }
                    }
                    Err(e) => {
                        emit_error(&e);
                        return 1;
                    }
                }
            }

            if doc
                .write_atomic(output_path, bilingual, cfg.preserve_ass_styles)
                .is_err()
            {
                emit_error("写入预览字幕文件失败");
                return 1;
            }

            let mut cov_lo = center;
            while cov_lo > 0
                && doc.entries[cov_lo - 1]
                    .trans_text
                    .as_deref()
                    .is_some_and(|s| !s.is_empty())
            {
                cov_lo -= 1;
            }
            let mut cov_hi = center;
            while cov_hi + 1 < doc.entries.len()
                && doc.entries[cov_hi + 1]
                    .trans_text
                    .as_deref()
                    .is_some_and(|s| !s.is_empty())
            {
                cov_hi += 1;
            }
            let cov_start = doc.entries[cov_lo].start_ms;
            let cov_end = doc.entries[cov_hi].end_ms;
            write_stdout_utf8(&format!(
                "PREVIEW\t{}\t{cov_start}\t{cov_end}\n",
                output_path.display()
            ));
            return 0;
        }

        // 2b. Full-subtitle streaming pass (up to 4 attempts on length truncation)
        emit_progress(5, "正在发送整份字幕至 AI 翻译...");
        let total = doc.entries.len();
        let mut last_flushed = 0usize;
        let mut start_idx = 0usize;

        for attempt in 0..4 {
            if start_idx >= total {
                break;
            }
            let ctx_count = if attempt == 0 { 0 } else { 10 };
            let Some(req_json) = build_request_json(
                &doc,
                start_idx,
                total,
                video_title,
                &target_lang,
                &cfg.model,
                &cfg.reasoning_effort,
                &cfg.glossary,
                true,
                ctx_count,
            ) else {
                emit_error("构造 AI 翻译请求失败");
                return 1;
            };

            let resp = {
                let mut sctx = StreamFlushCtx {
                    doc: &mut doc,
                    out_path: output_path,
                    progress_file,
                    bilingual,
                    preserve_ass: cfg.preserve_ass_styles,
                    last_flushed,
                };
                let r = chat_request(
                    &endpoint,
                    &cfg.api_key,
                    cfg.use_proxy,
                    &req_json,
                    total,
                    start_idx,
                    Some(&mut sctx),
                );
                last_flushed = sctx.last_flushed;
                r
            };

            let resp = match resp {
                Ok(r) => r,
                Err(e) => {
                    emit_error(&e);
                    return 1;
                }
            };

            let applied = apply_numbered_translations(&mut doc, &resp.content);
            let next_missing = doc.first_missing_index();
            if next_missing > last_flushed && next_missing > 0 {
                if doc
                    .write_atomic(output_path, bilingual, cfg.preserve_ass_styles)
                    .is_ok()
                {
                    last_flushed = next_missing;
                    if let Some(pf) = progress_file {
                        write_progress_file_atomic(
                            pf,
                            next_missing,
                            total,
                            doc.entries[next_missing - 1].end_ms,
                        );
                    }
                }
            }

            if next_missing >= total {
                break;
            }
            if applied == 0 && resp.finish_reason.as_deref() != Some("length") {
                break;
            }
            start_idx = next_missing;
            emit_progress(
                ((start_idx * 95) / total) as u32,
                &format!("续翻剩余条目 ({start_idx}/{total})..."),
            );
        }

        if doc
            .write_atomic(output_path, bilingual, cfg.preserve_ass_styles)
            .is_err()
        {
            emit_error("写入译文字幕文件失败");
            return 1;
        }

        emit_progress(100, "AI 字幕翻译完成");
        write_stdout_utf8(&format!("DONE\t{}\n", output_path.display()));
        0
    }

    pub fn run(args: &[String]) -> i32 {
        let mut mode_gui = false;
        let mut mode_translate = false;
        let mut window_mode = false;
        let mut window_ms: i64 = 0;
        let mut window_before: usize = 5;
        let mut window_after: usize = 15;
        let mut config_path: Option<PathBuf> = None;
        let mut tracks_path: Option<String> = None;
        let mut input_path: Option<PathBuf> = None;
        let mut output_path: Option<PathBuf> = None;
        let mut video_title = String::new();
        let mut dict_dir = PathBuf::new();
        let mut cache_path: Option<PathBuf> = None;
        let mut progress_file: Option<PathBuf> = None;
        let mut owner_hwnd = std::ptr::null_mut();

        let mut i = 0;
        while i < args.len() {
            match args[i].as_str() {
                "--gui" => {
                    mode_gui = true;
                    i += 1;
                }
                "--translate" => {
                    mode_translate = true;
                    i += 1;
                }
                "--config" if i + 1 < args.len() => {
                    config_path = Some(PathBuf::from(&args[i + 1]));
                    i += 2;
                }
                "--tracks" if i + 1 < args.len() => {
                    tracks_path = Some(args[i + 1].clone());
                    i += 2;
                }
                "--owner-hwnd" if i + 1 < args.len() => {
                    owner_hwnd = parse_owner_hwnd(&args[i + 1]);
                    i += 2;
                }
                "--input" if i + 1 < args.len() => {
                    input_path = Some(PathBuf::from(&args[i + 1]));
                    i += 2;
                }
                "--output" if i + 1 < args.len() => {
                    output_path = Some(PathBuf::from(&args[i + 1]));
                    i += 2;
                }
                "--title" if i + 1 < args.len() => {
                    video_title = args[i + 1].clone();
                    i += 2;
                }
                "--dict-dir" if i + 1 < args.len() => {
                    dict_dir = PathBuf::from(&args[i + 1]);
                    i += 2;
                }
                "--window-ms" if i + 1 < args.len() => {
                    window_mode = true;
                    window_ms = args[i + 1].parse().unwrap_or(0);
                    i += 2;
                }
                "--window-before" if i + 1 < args.len() => {
                    window_before = args[i + 1].parse().unwrap_or(5);
                    i += 2;
                }
                "--window-after" if i + 1 < args.len() => {
                    window_after = args[i + 1].parse().unwrap_or(15);
                    i += 2;
                }
                "--cache" if i + 1 < args.len() => {
                    cache_path = Some(PathBuf::from(&args[i + 1]));
                    i += 2;
                }
                "--progress-file" if i + 1 < args.len() => {
                    progress_file = Some(PathBuf::from(&args[i + 1]));
                    i += 2;
                }
                _ => i += 1,
            }
        }

        if mode_gui {
            if let Some(cfg) = config_path {
                return run_gui(cfg, tracks_path.as_deref(), owner_hwnd);
            }
        } else if mode_translate {
            if let (Some(cfg), Some(inp), Some(out)) = (config_path, input_path, output_path) {
                return run_translate(
                    &cfg,
                    &inp,
                    &out,
                    &video_title,
                    &dict_dir,
                    window_mode,
                    window_ms,
                    window_before,
                    window_after,
                    cache_path.as_deref(),
                    progress_file.as_deref(),
                );
            }
        }

        emit_error("用法错误：需要 --gui 或 --translate 参数");
        1
    }
}

#[cfg(windows)]
pub fn run(args: &[String]) -> i32 {
    runner::run(args)
}

#[cfg(not(windows))]
pub fn run(_args: &[String]) -> i32 {
    eprintln!("ai-sub runtime mode is only supported on Windows");
    1
}
