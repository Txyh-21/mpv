-- ai_sub_translate.lua — AI 字幕翻译与本地简繁转换协调脚本 (Txyh-21/mpv)
-- 支持长视频无断档翻译：
--   1. 首屏极速加载 [当前-5, 当前+15] 句，提前 25 秒自动预取下一段 20 句（带前 5 句已译上下文）
--   2. 后台整篇完整上下文翻译通过 SSE 边收边刷盘，追上播放进度后自动无缝接管并停止局部预取
--   3. 用户拖动进度条跳到未翻译区时自动插队预取，整篇完成后自动切至最终完整字幕

local mp = require("mp")
local utils = require("mp.utils")
local msg = require("mp.msg")

package.path = mp.command_native({"expand-path", "~~/script-modules/?.lua"}) .. ";" .. package.path
local common = require("zh_common")

local LANG_TAGS = {
    ["简体中文"] = "zh-hans",
    ["繁体中文"] = "zh-hant",
    ["繁體中文"] = "zh-hant",
    ["英语"] = "en",
    ["日语"] = "ja",
    ["韩语"] = "ko",
    ["法语"] = "fr",
    ["德语"] = "de",
    ["西班牙语"] = "es",
    ["俄语"] = "ru",
}

local PREFETCH_MARGIN_MS = 25000 -- 前方剩余缓冲不足 25 秒时提前预取下一段

local PATHS
do
    local exe_dir = common.get_exe_dir()
    local temp_root = ((os.getenv("TEMP") or os.getenv("TMP") or "."):gsub("[/\\]+$", ""))
    PATHS = {
        exe_dir = exe_dir,
        helper_exe = utils.join_path(exe_dir, "mpv-helper.exe"),
        config_path = utils.join_path(exe_dir, "portable_config\\script-opts\\ai_sub.json"),
        dict_dir = utils.join_path(exe_dir, "portable_config\\ai-sub-dict"),
        cache_dir = utils.join_path(temp_root, "mpv-ai-sub-cache"),
        temp_root = temp_root,
    }
end

local state = {
    job_id = 0,
    busy = false,
    full_done = false,
    gui_open = false,
    preview_busy = false,
    preview_disabled = false,
    preview_sid = nil,
    full_sid = nil,
    active_ai_sid = 0,
    active_ai_path = "",
    preview_output = nil,
    preview_cache = nil,
    progress_file = nil,
    cov_start_ms = nil,
    cov_end_ms = nil,
    full_cov_end_ms = -1,
    full_flushed_done = 0,
    active_job = nil,
    monitor_timer = nil,
    export_proc = nil,
    preview_proc = nil,
    full_proc = nil,
}

local function set_busy(busy, status_text)
    state.busy = busy
    mp.set_property_bool("user-data/ai-sub/busy", busy)
    mp.set_property("user-data/ai-sub/status", status_text or "")
end

local function set_active_ai_sub(sid, path)
    local num_sid = tonumber(sid) or 0
    if num_sid < 0 then
        num_sid = 0
    end
    state.active_ai_sid = num_sid
    state.active_ai_path = path or ""
    mp.set_property_number("user-data/ai-sub/active-sid", num_sid)
    mp.set_property("user-data/ai-sub/active-path", state.active_ai_path)
end

local function show_osd(text, duration)
    mp.osd_message(text, duration or 4)
end

local function stop_monitor_timer()
    if state.monitor_timer then
        state.monitor_timer:kill()
        state.monitor_timer = nil
    end
end

local function abort_active_procs()
    for _, key in ipairs({ "export_proc", "preview_proc", "full_proc" }) do
        local proc = state[key]
        if proc then
            state[key] = nil
            if mp.abort_async_command then
                pcall(mp.abort_async_command, proc)
            end
        end
    end
end

local function cleanup_partial_output()
    if not state.full_done and state.active_job and state.active_job.output_sub then
        os.remove(state.active_job.output_sub)
    end
end

local function cleanup_temp_files()
    if state.preview_output then
        os.remove(state.preview_output)
        state.preview_output = nil
    end
    if state.preview_cache then
        os.remove(state.preview_cache)
        state.preview_cache = nil
    end
    if state.progress_file then
        os.remove(state.progress_file)
        state.progress_file = nil
    end
end

local function reset_job_state(done_flag)
    state.full_done = done_flag
    state.preview_busy = false
    state.preview_disabled = done_flag
    state.preview_sid = nil
    state.full_sid = nil
    state.cov_start_ms = nil
    state.cov_end_ms = nil
    state.full_cov_end_ms = -1
    state.full_flushed_done = 0
    state.active_job = nil
end

local function read_config()
    local cfg = {
        target_lang = "简体中文",
        custom_lang = "",
        output_mode = "pure",
        save_next_to_video = false,
    }
    local parsed = common.read_json(PATHS.config_path)
    if parsed then
        for k, v in pairs(parsed) do
            cfg[k] = v
        end
    end
    return cfg
end

local function effective_target_lang(cfg)
    if cfg.target_lang == "自定义" and common.trim(cfg.custom_lang) ~= "" then
        return common.trim(cfg.custom_lang)
    end
    local lang = common.trim(cfg.target_lang)
    return lang ~= "" and lang or "简体中文"
end

local function lang_to_tag(lang)
    if LANG_TAGS[lang] then
        return LANG_TAGS[lang]
    end
    local clean = (lang:gsub("[^%w%-_]+", "_"):gsub("^_+", ""):gsub("_+$", ""))
    return clean ~= "" and clean:lower() or "translated"
end

local function fnv1a_hex(s)
    local hash = 2166136261
    for i = 1, #s do
        local b = s:byte(i)
        local xor = 0
        local bit = 1
        local a, c = hash, b
        for _ = 1, 32 do
            if (a % 2) ~= (c % 2) then
                xor = xor + bit
            end
            a = math.floor(a / 2)
            c = math.floor(c / 2)
            bit = bit * 2
        end
        hash = (xor * 16777619) % 4294967296
    end
    return string.format("%08x", hash)
end

local function sanitize_filename(name)
    local s = common.trim((name or "subtitle"):gsub('[<>:"/\\|%?%*]', "_"))
    if #s > 80 then
        s = s:sub(1, 80)
    end
    return s ~= "" and s or "subtitle"
end

local function is_bitmap_track(t)
    return common.BITMAP_CODECS[(t.codec or ""):lower()] == true
end

local function is_ai_generated_track(t)
    if not t or t.type ~= "sub" then
        return false
    end
    if state.active_ai_sid and state.active_ai_sid > 0 and t.id == state.active_ai_sid then
        return true
    end
    if t.external and t["external-filename"] then
        local ep = common.norm_path(t["external-filename"])
        if state.active_ai_path and state.active_ai_path ~= "" and ep == common.norm_path(state.active_ai_path) then
            return true
        end
        if PATHS.cache_dir and PATHS.cache_dir ~= "" then
            local nc = common.norm_path(PATHS.cache_dir)
            if ep:sub(1, #nc) == nc then
                return true
            end
        end
    end
    local title = t.title or ""
    return title == "AI 预览字幕"
        or title:sub(1, #"AI 译文") == "AI 译文"
        or title:sub(1, #"简繁转换 (") == "简繁转换 ("
end

local function collect_text_sub_tracks()
    local tracks = mp.get_property_native("track-list") or {}
    local out = {}
    for _, t in ipairs(tracks) do
        if t.type == "sub" and not is_bitmap_track(t) and not is_ai_generated_track(t) then
            local parts = { string.format("#%d", t.id) }
            if t.title and t.title ~= "" then
                parts[#parts + 1] = t.title
            elseif t.lang and t.lang ~= "" then
                parts[#parts + 1] = t.lang
            else
                parts[#parts + 1] = "字幕"
            end
            if t.lang and t.lang ~= "" and t.title and t.title ~= "" then
                parts[#parts + 1] = "(" .. t.lang .. ")"
            end
            parts[#parts + 1] = t.external and "[外挂]" or "[内封]"
            if t.selected then
                parts[#parts + 1] = "[当前]"
            end
            out[#out + 1] = {
                id = t.id,
                label = table.concat(parts, " "),
                track = t,
            }
        end
    end
    return out
end

local function find_target_track(explicit_sid)
    local text_tracks = collect_text_sub_tracks()
    if #text_tracks == 0 then
        return nil, "当前视频没有可翻译的文本字幕轨（不支持图形/PGS/VobSub 字幕）"
    end

    if explicit_sid and explicit_sid > 0 then
        for _, item in ipairs(text_tracks) do
            if item.id == explicit_sid then
                return item.track, nil
            end
        end
    end

    for _, item in ipairs(text_tracks) do
        if item.track.selected then
            return item.track, nil
        end
    end

    return text_tracks[1].track, nil
end

local function get_video_title()
    local filename = common.trim(mp.get_property("filename/no-ext") or "")
    if filename ~= "" then
        return filename
    end
    local media_title = common.trim(mp.get_property("media-title") or "")
    return media_title ~= "" and media_title or "Unknown Video"
end

local function compute_output_path(cfg, source_ext, track_id)
    local lang = effective_target_lang(cfg)
    local tag = lang_to_tag(lang)
    local mode_suffix = (cfg.output_mode == "bilingual") and ".bi" or ""
    local video_path = mp.get_property("path") or ""
    local stem = sanitize_filename(mp.get_property("filename/no-ext") or "subtitle")
    local ext = source_ext or ".ass"

    if cfg.save_next_to_video and video_path ~= "" and not common.is_url(video_path) then
        local vdir = utils.split_path(video_path)
        if vdir and vdir ~= "" then
            return utils.join_path(vdir, string.format("%s.%s%s%s", stem, tag, mode_suffix, ext))
        end
    end

    local h = fnv1a_hex(video_path .. "|" .. tostring(track_id) .. "|" .. tag .. mode_suffix)
    return utils.join_path(PATHS.cache_dir, string.format("%s_%s.%s%s%s", stem, h, tag, mode_suffix, ext))
end

local function read_full_progress(path)
    if not path then
        return nil
    end
    local f = io.open(path, "rb")
    if not f then
        return nil
    end
    local line = f:read("*l")
    f:close()
    if not line then
        return nil
    end
    local done, total, end_ms = line:match("^(%d+)\t(%d+)\t(%-?%d+)$")
    if done then
        return tonumber(done), tonumber(total), tonumber(end_ms)
    end
    return nil
end

local open_settings -- forward declaration

local function find_sub_track_id_by_path(target_path)
    if not target_path or target_path == "" then
        return nil
    end
    local want = common.norm_path(target_path)
    local tracks = mp.get_property_native("track-list") or {}
    local found = nil
    for _, t in ipairs(tracks) do
        if t.type == "sub" and t.external and common.norm_path(t["external-filename"]) == want then
            found = t.id
        end
    end
    return found
end

local function remove_ai_sub_tracks(paths_set, cache_dir)
    local norm_cache = cache_dir and common.norm_path(cache_dir) or nil
    local targets = {}
    for _, p in ipairs(paths_set or {}) do
        if p and p ~= "" then
            targets[common.norm_path(p)] = true
        end
    end
    local tracks = mp.get_property_native("track-list") or {}
    -- Remove in reverse order so track indices stay stable
    for i = #tracks, 1, -1 do
        local t = tracks[i]
        if t.type == "sub" and t.external then
            local ep = common.norm_path(t["external-filename"])
            local in_cache = norm_cache and ep:sub(1, #norm_cache) == norm_cache
            if targets[ep] or in_cache then
                mp.commandv("sub-remove", tostring(t.id))
            end
        end
    end
end

local function replace_and_select_sub(path, title, cleanup_paths, cache_dir)
    remove_ai_sub_tracks(cleanup_paths, cache_dir)
    mp.commandv("sub-add", path, "select", title or "AI 译文")
    local sid = find_sub_track_id_by_path(path)
    if sid then
        mp.set_property_number("sid", sid)
        set_active_ai_sub(sid, path)
    else
        set_active_ai_sub(0, path)
    end
    return sid
end

local function build_translate_args(input_sub, output_sub, video_title, extra_args)
    local args = {
        PATHS.helper_exe,
        "ai-sub",
        "--translate",
        "--config", PATHS.config_path,
        "--input", input_sub,
        "--output", output_sub,
        "--title", video_title,
        "--dict-dir", PATHS.dict_dir,
    }
    for _, a in ipairs(extra_args or {}) do
        args[#args + 1] = a
    end
    return args
end

local function run_preview_window(job, anchor_ms, before_n, after_n)
    if not job or job.id ~= state.job_id then
        return
    end
    if state.full_done or state.preview_disabled or state.preview_busy then
        return
    end

    state.preview_busy = true
    local target_ms = math.max(0, math.floor(anchor_ms or 0))

    local proc
    proc = mp.command_native_async({
        name = "subprocess",
        playback_only = false,
        capture_stdout = true,
        capture_stderr = true,
        args = build_translate_args(job.input_sub, job.preview_output, job.video_title, {
            "--window-ms", tostring(target_ms),
            "--window-before", tostring(before_n or 5),
            "--window-after", tostring(after_n or 15),
            "--cache", job.preview_cache,
        }),
    }, function(success, res, _)
        if state.preview_proc == proc then
            state.preview_proc = nil
        end
        state.preview_busy = false
        if job.id ~= state.job_id or state.full_done or not success or not res then
            return
        end

        local stdout = res.stdout or ""
        if res.status == 3 or stdout:find("NEED_CONFIG", 1, true) or
           stdout:find("LOCAL_FAST", 1, true) or stdout:find("SKIP_SHORT", 1, true) then
            state.preview_disabled = true
            return
        end

        for line in stdout:gmatch("[^\r\n]+") do
            local ppath, s_ms, e_ms = line:match("^PREVIEW\t([^\t]+)\t(%-?%d+)\t(%-?%d+)$")
            if ppath then
                state.cov_start_ms = tonumber(s_ms)
                state.cov_end_ms = tonumber(e_ms)
                -- Only switch to preview track if full stream hasn't already covered current pos
                local pos_ms = math.floor((mp.get_property_number("time-pos") or 0) * 1000)
                if state.full_sid and state.full_cov_end_ms >= pos_ms + 5000 then
                    return
                end
                local first_preview = (state.preview_sid == nil)
                state.preview_sid = replace_and_select_sub(
                    ppath,
                    "AI 预览字幕",
                    { ppath, job.preview_output },
                    nil
                )
                if first_preview then
                    show_osd("已加载预览字幕，后台正在流式翻译完整字幕...", 3.5)
                end
                return
            end
        end
    end)
    state.preview_proc = proc
end

local function monitor_translation()
    if not state.busy or state.full_done then
        return
    end
    local job = state.active_job
    if not job or job.id ~= state.job_id then
        return
    end

    local pos = mp.get_property_number("time-pos")
    local pos_ms = pos and math.floor(pos * 1000) or 0

    -- 1. Check live SSE streaming progress from Full Worker
    local done_n, total_n, full_end_ms = read_full_progress(job.progress_file)
    if done_n and total_n and full_end_ms then
        set_busy(true, string.format("翻译中 %d/%d", done_n, total_n))
        local grew = done_n > state.full_flushed_done
        state.full_flushed_done = done_n
        state.full_cov_end_ms = full_end_ms

        -- Full stream covers current playback position with >= 5s cushion: seamlessly take over!
        if pos_ms <= full_end_ms - 5000 then
            if not state.full_sid or grew then
                state.preview_sid = nil
                state.full_sid = replace_and_select_sub(
                    job.output_sub,
                    "AI 译文 (" .. job.target_lang .. ")",
                    { job.preview_output, job.output_sub },
                    PATHS.cache_dir
                )
            end
            -- Full stream is ahead of playback; no preview prefetch needed while within covered range
            if pos_ms <= full_end_ms - PREFETCH_MARGIN_MS then
                return
            end
        end
    end

    -- 2. Otherwise (before full stream catches up, or user seeked ahead): lookahead prefetch
    if state.preview_disabled or state.preview_busy or not pos then
        return
    end

    if not state.cov_start_ms or not state.cov_end_ms or
       pos_ms < state.cov_start_ms or pos_ms > state.cov_end_ms then
        -- Outside current preview window (initial or seek jump): grab [-5, +15] around pos_ms
        run_preview_window(job, pos_ms, 5, 15)
    elseif pos_ms > (state.cov_end_ms - PREFETCH_MARGIN_MS) then
        -- Approaching end of preview buffer (<25s left): prefetch next 20 lines ahead of cov_end_ms
        run_preview_window(job, state.cov_end_ms + 500, 0, 20)
    end
end

local function launch_dual_stage(input_sub, output_sub, source_ext, video_title, target_lang, cleanup_input)
    state.job_id = state.job_id + 1
    local job_id = state.job_id

    abort_active_procs()
    stop_monitor_timer()
    cleanup_temp_files()

    local tag = fnv1a_hex(tostring(os.time()) .. "|" .. tostring(job_id) .. "|" .. output_sub)
    local preview_output = utils.join_path(PATHS.cache_dir, string.format("preview_%s%s", tag, source_ext or ".ass"))
    local preview_cache = utils.join_path(PATHS.cache_dir, string.format("preview_%s.cache", tag))
    local progress_file = utils.join_path(PATHS.cache_dir, string.format("progress_%s.txt", tag))

    local job = {
        id = job_id,
        input_sub = input_sub,
        output_sub = output_sub,
        preview_output = preview_output,
        preview_cache = preview_cache,
        progress_file = progress_file,
        video_title = video_title,
        target_lang = target_lang or "简体中文",
    }

    reset_job_state(false)
    state.preview_output = preview_output
    state.preview_cache = preview_cache
    state.progress_file = progress_file
    state.active_job = job

    set_busy(true, "翻译中...")
    show_osd("AI 字幕翻译中（优先加载当前片段，后台流式翻译整篇字幕）...", 5)

    -- Stage 1: Fast lookahead preview [-5, +15] around current playback position
    local cur_pos = mp.get_property_number("time-pos") or 0
    run_preview_window(job, math.floor(cur_pos * 1000), 5, 15)
    state.monitor_timer = mp.add_periodic_timer(1.5, monitor_translation)

    -- Stage 2: Full-subtitle context translation with live SSE streaming flush
    local full_proc
    full_proc = mp.command_native_async({
        name = "subprocess",
        playback_only = false,
        capture_stdout = true,
        capture_stderr = true,
        args = build_translate_args(input_sub, output_sub, video_title, {
            "--progress-file", progress_file,
        }),
    }, function(success, res, err)
        if state.full_proc == full_proc then
            state.full_proc = nil
        end
        if cleanup_input and input_sub then
            os.remove(input_sub)
        end

        if job_id ~= state.job_id then
            os.remove(preview_output)
            os.remove(preview_cache)
            os.remove(progress_file)
            return
        end

        -- Full pass completed: permanently stop all preview requests & monitoring
        state.full_done = true
        state.preview_disabled = true
        state.active_job = nil
        stop_monitor_timer()
        set_busy(false, "")

        if not success or not res then
            cleanup_temp_files()
            show_osd("AI 字幕翻译启动失败: " .. tostring(err or "未知错误"), 5)
            return
        end

        local stdout = res.stdout or ""
        local done_path = nil
        local err_text = nil
        local need_config = (res.status == 3)
        local used_local_dict = false

        for line in stdout:gmatch("[^\r\n]+") do
            if line == "NEED_CONFIG" then
                need_config = true
            elseif line:sub(1, 5) == "DONE\t" then
                done_path = common.trim(line:sub(6))
            elseif line:sub(1, 6) == "ERROR\t" then
                err_text = common.trim(line:sub(7))
            elseif line:find("本地词库", 1, true) then
                used_local_dict = true
            end
        end

        if need_config then
            cleanup_temp_files()
            show_osd("请先在设置中填写 API Key（简繁中文互转无需 API）", 5)
            open_settings()
            return
        end

        if res.status == 0 and done_path and done_path ~= "" then
            state.preview_sid = nil
            local title = used_local_dict
                and ("简繁转换 (" .. job.target_lang .. ")")
                or ("AI 译文 (" .. job.target_lang .. ")")
            state.full_sid = replace_and_select_sub(
                done_path,
                title,
                { preview_output, output_sub, done_path },
                PATHS.cache_dir
            )
            cleanup_temp_files()
            show_osd(used_local_dict
                and "本地 OpenCC 简繁转换完成，已自动加载字幕"
                or "完整 AI 字幕翻译完成，已无缝切换", 4)
            return
        end

        cleanup_temp_files()
        local reason = err_text or common.trim(res.stderr or "")
        if reason == "" then
            reason = "退出码 " .. tostring(res.status)
        end
        msg.error("AI subtitle translation failed: " .. reason)
        show_osd("AI 字幕翻译失败: " .. reason, 6)
    end)
    state.full_proc = full_proc
end

local function has_sub_track_id(target_sid)
    if not target_sid or target_sid <= 0 then
        return false
    end
    local tracks = mp.get_property_native("track-list") or {}
    for _, t in ipairs(tracks) do
        if t.type == "sub" and t.id == target_sid then
            return true
        end
    end
    return false
end

local function abort_current_translation(silent)
    state.job_id = state.job_id + 1
    abort_active_procs()
    stop_monitor_timer()
    cleanup_partial_output()
    cleanup_temp_files()
    if state.active_ai_sid > 0 and not state.full_done then
        remove_ai_sub_tracks({ state.active_ai_path }, nil)
        set_active_ai_sub(0, "")
    end
    reset_job_state(false)
    set_busy(false, "")
    if not silent then
        show_osd("已取消 AI 字幕翻译", 3)
    end
end

local function cancel_translate()
    if not state.busy then
        show_osd("当前没有正在进行的 AI 字幕翻译", 2.5)
        return
    end
    abort_current_translation(false)
end

local function clear_cache()
    if state.busy then
        show_osd("AI 字幕翻译进行中，请先取消后再清理缓存", 3)
        return
    end
    local files = utils.readdir(PATHS.cache_dir, "files") or {}
    local removed = 0
    for _, name in ipairs(files) do
        if os.remove(utils.join_path(PATHS.cache_dir, name)) then
            removed = removed + 1
        end
    end
    if removed > 0 then
        show_osd(string.format("已清理 %d 个 AI 字幕缓存文件", removed), 3)
    else
        show_osd("当前没有可清理的 AI 字幕缓存", 2.5)
    end
end

local function start_translate(explicit_sid_str, force_str)
    local retranslate = (force_str == "retranslate")
    local force = (force_str == "force") or retranslate

    if state.busy then
        if retranslate then
            abort_current_translation(true)
        else
            show_osd("AI 字幕翻译正在进行中，请稍候...", 3)
            return
        end
    end

    if retranslate and state.active_ai_path and state.active_ai_path ~= "" then
        os.remove(state.active_ai_path)
        remove_ai_sub_tracks({ state.active_ai_path }, PATHS.cache_dir)
        set_active_ai_sub(0, "")
        state.full_done = false
    end

    if not force and state.active_ai_sid and state.active_ai_sid > 0 then
        if has_sub_track_id(state.active_ai_sid) then
            local cur_sid = mp.get_property_native("sid")
            if cur_sid == state.active_ai_sid then
                mp.set_property("sid", "no")
                return
            elseif state.full_done then
                mp.set_property_number("sid", state.active_ai_sid)
                return
            end
        else
            set_active_ai_sub(0, "")
        end
    end

    local track, terr = find_target_track(tonumber(explicit_sid_str))
    if not track then
        show_osd(terr or "未找到可翻译的字幕轨", 4)
        return
    end

    local cfg = read_config()
    local video_title = get_video_title()
    local target_lang = effective_target_lang(cfg)

    local ext_path = track["external-filename"]
    local is_local_ext = track.external and ext_path and ext_path ~= "" and not common.is_url(ext_path)

    local source_ext = ".ass"
    if is_local_ext then
        local ext = ext_path:match("(%.[^%.\\/]+)$")
        ext = ext and ext:lower() or ".srt"
        if ext ~= ".ass" and ext ~= ".ssa" and ext ~= ".vtt" and ext ~= ".srt" then
            ext = ".srt"
        end
        source_ext = ext
    end

    local output_sub = compute_output_path(cfg, source_ext, track.id)

    -- Reuse complete cached translation on disk unless force/retranslate was requested
    if not force then
        local finfo = utils.file_info(output_sub)
        if finfo and finfo.is_file and (finfo.size or 0) > 0 then
            state.full_done = true
            state.preview_disabled = true
            state.preview_sid = nil
            state.full_sid = replace_and_select_sub(
                output_sub,
                "AI 译文 (" .. target_lang .. ")",
                { output_sub },
                PATHS.cache_dir
            )
            show_osd("已加载缓存的 AI 译文（可在右键字幕菜单中重新翻译）", 3.5)
            return
        end
    else
        os.remove(output_sub)
    end

    if is_local_ext then
        launch_dual_stage(ext_path, output_sub, source_ext, video_title, target_lang, false)
        return
    end

    -- Embedded text subtitle: export full track to temporary .ass via built-in export-subtitle command
    state.job_id = state.job_id + 1
    local export_job_id = state.job_id
    set_busy(true, "提取字幕中...")
    show_osd("正在提取内封字幕...", 4)
    local temp_export = utils.join_path(
        PATHS.temp_root,
        string.format("mpv-ai-sub-export-%s-%d.ass", fnv1a_hex(tostring(os.time()) .. video_title), track.id)
    )

    local export_proc
    export_proc = mp.command_native_async({ "export-subtitle", tostring(track.id), temp_export }, function(ok, _, e)
        if state.export_proc == export_proc then
            state.export_proc = nil
        end
        if export_job_id ~= state.job_id then
            os.remove(temp_export)
            return
        end
        if not ok then
            set_busy(false, "")
            os.remove(temp_export)
            show_osd("提取内封字幕失败: " .. tostring(e or "该轨道不支持导出"), 5)
            return
        end
        launch_dual_stage(temp_export, output_sub, ".ass", video_title, target_lang, true)
    end)
    state.export_proc = export_proc
end

open_settings = function()
    if state.gui_open then
        show_osd("AI 字幕翻译设置窗口已打开", 2)
        return
    end

    local simple_tracks = {}
    for _, item in ipairs(collect_text_sub_tracks()) do
        simple_tracks[#simple_tracks + 1] = {
            id = item.id,
            label = item.label,
        }
    end

    local tracks_file = utils.join_path(PATHS.temp_root, "mpv-ai-sub-tracks.json")
    common.write_json(tracks_file, simple_tracks)

    local args = common.append_owner_hwnd({
        PATHS.helper_exe,
        "ai-sub",
        "--gui",
        "--config", PATHS.config_path,
        "--tracks", tracks_file,
    })

    state.gui_open = true
    mp.command_native_async({
        name = "subprocess",
        playback_only = false,
        capture_stdout = true,
        capture_stderr = true,
        args = args,
    }, function(success, res, err)
        state.gui_open = false
        os.remove(tracks_file)
        if not success or not res then
            show_osd("无法打开 AI 字幕翻译设置: " .. tostring(err or "未知错误"), 4)
            return
        end

        if res.status == 10 then
            local sid = nil
            for line in (res.stdout or ""):gmatch("[^\r\n]+") do
                local m = line:match("^TRANSLATE\t(%d+)$")
                if m then
                    sid = tonumber(m)
                    break
                end
            end
            start_translate(sid and sid > 0 and tostring(sid) or "", "force")
        elseif res.status == 0 then
            show_osd("AI 字幕翻译设置已保存", 2.5)
        end
    end)
end

-- Initialize shared user-data properties for select.lua & context menu
set_busy(false, "")
set_active_ai_sub(0, "")
mp.set_property("user-data/ai-sub/cache-dir", PATHS.cache_dir or "")

mp.register_event("seek", monitor_translation)
mp.register_event("end-file", function()
    state.job_id = state.job_id + 1
    abort_active_procs()
    cleanup_partial_output()
    reset_job_state(true)
    set_active_ai_sub(0, "")
    stop_monitor_timer()
    cleanup_temp_files()
    if state.busy then
        set_busy(false, "")
    end
end)

mp.register_script_message("ai-sub/settings", open_settings)
mp.register_script_message("ai-sub/translate", start_translate)
mp.register_script_message("ai-sub/cancel", cancel_translate)
mp.register_script_message("ai-sub/retranslate", function()
    start_translate("", "retranslate")
end)
mp.register_script_message("ai-sub/clear-cache", clear_cache)
