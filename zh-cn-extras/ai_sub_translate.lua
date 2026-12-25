-- ai_sub_translate.lua — AI 字幕翻译与本地简繁转换协调脚本 (Txyh-21/mpv)
-- 配合 ModernZ / select.lua 字幕菜单顶部 "AI 字幕翻译" 与右侧齿轮按钮使用。

local mp = require("mp")
local utils = require("mp.utils")
local msg = require("mp.msg")

local BITMAP_CODECS = {
    hdmv_pgs_subtitle = true,
    dvd_subtitle = true,
    dvb_subtitle = true,
    xsub = true,
    pgssub = true,
    vobsub = true,
}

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

local state = {
    busy = false,
    gui_open = false,
}

local function trim(s)
    return ((s or ""):gsub("^%s+", ""):gsub("%s+$", ""))
end

local function set_busy(busy, status_text)
    state.busy = busy
    mp.set_property_bool("user-data/ai-sub/busy", busy)
    mp.set_property("user-data/ai-sub/status", status_text or "")
end

local function show_osd(text, duration)
    mp.osd_message(text, duration or 4)
end

local function get_exe_dir()
    local dir = mp.command_native({"expand-path", "~~exe_dir/"})
    if dir and dir ~= "" then
        dir = dir:gsub("[/\\]+$", "")
        if dir:match("^[A-Za-z]:$") then
            dir = dir .. "\\"
        end
        return dir
    end
    local sdir = mp.get_script_directory() or "."
    local parent1 = utils.split_path(sdir)
    local parent2 = utils.split_path((parent1:gsub("[/\\]+$", "")))
    return (parent2:gsub("[/\\]+$", ""))
end

local function get_paths()
    local exe_dir = get_exe_dir()
    local temp_root = os.getenv("TEMP") or os.getenv("TMP") or "."
    temp_root = (temp_root:gsub("[/\\]+$", ""))
    return {
        exe_dir = exe_dir,
        helper_exe = utils.join_path(exe_dir, "mpv-ai-sub.exe"),
        config_path = utils.join_path(exe_dir, "portable_config\\script-opts\\ai_sub.json"),
        dict_dir = utils.join_path(exe_dir, "portable_config\\ai-sub-dict"),
        cache_dir = utils.join_path(temp_root, "mpv-ai-sub-cache"),
        temp_root = temp_root,
    }
end

local function read_config(config_path)
    local cfg = {
        target_lang = "简体中文",
        custom_lang = "",
        output_mode = "pure",
        save_next_to_video = false,
    }
    local f = io.open(config_path, "rb")
    if not f then
        return cfg
    end
    local content = f:read("*a")
    f:close()
    local parsed = utils.parse_json(content or "")
    if type(parsed) == "table" then
        for k, v in pairs(parsed) do
            cfg[k] = v
        end
    end
    return cfg
end

local function effective_target_lang(cfg)
    if cfg.target_lang == "自定义" and trim(cfg.custom_lang) ~= "" then
        return trim(cfg.custom_lang)
    end
    return trim(cfg.target_lang) ~= "" and trim(cfg.target_lang) or "简体中文"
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
        -- 32-bit FNV-1a without bitop dependency
        local xor = 0
        local bit = 1
        local a, c = hash, b
        for _ = 1, 32 do
            local ab = a % 2
            local cb = c % 2
            if ab ~= cb then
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
    local s = (name or "subtitle"):gsub('[<>:"/\\|%?%*]', "_")
    s = trim(s)
    if #s > 80 then
        s = s:sub(1, 80)
    end
    return s ~= "" and s or "subtitle"
end

local function is_bitmap_track(t)
    local codec = (t.codec or ""):lower()
    return BITMAP_CODECS[codec] == true
end

local function collect_text_sub_tracks()
    local tracks = mp.get_property_native("track-list") or {}
    local out = {}
    for _, t in ipairs(tracks) do
        if t.type == "sub" and not is_bitmap_track(t) then
            local parts = {}
            parts[#parts + 1] = string.format("#%d", t.id)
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
    local media_title = trim(mp.get_property("media-title") or "")
    local filename = trim(mp.get_property("filename/no-ext") or "")
    if filename ~= "" then
        return filename
    end
    return media_title ~= "" and media_title or "Unknown Video"
end

local function compute_output_path(paths, cfg, source_ext, track_id)
    local lang = effective_target_lang(cfg)
    local tag = lang_to_tag(lang)
    local mode_suffix = (cfg.output_mode == "bilingual") and ".bi" or ""
    local video_path = mp.get_property("path") or ""
    local stem = sanitize_filename(mp.get_property("filename/no-ext") or "subtitle")
    local ext = source_ext or ".ass"

    local is_url = video_path:match("^[a-zA-Z][a-zA-Z0-9+%-%.]*://") ~= nil
    if cfg.save_next_to_video and video_path ~= "" and not is_url then
        local vdir = utils.split_path(video_path)
        if vdir and vdir ~= "" then
            return utils.join_path(vdir, string.format("%s.%s%s%s", stem, tag, mode_suffix, ext))
        end
    end

    local h = fnv1a_hex(video_path .. "|" .. tostring(track_id) .. "|" .. tag .. mode_suffix)
    return utils.join_path(paths.cache_dir, string.format("%s_%s.%s%s%s", stem, h, tag, mode_suffix, ext))
end

local open_settings -- forward declaration

local function run_helper_translate(paths, input_sub, output_sub, video_title, cleanup_input)
    set_busy(true, "翻译中...")
    show_osd("AI 字幕翻译中，请稍候...", 6)

    mp.command_native_async({
        name = "subprocess",
        playback_only = false,
        capture_stdout = true,
        capture_stderr = true,
        args = {
            paths.helper_exe,
            "--translate",
            "--config", paths.config_path,
            "--input", input_sub,
            "--output", output_sub,
            "--title", video_title,
            "--dict-dir", paths.dict_dir,
        },
    }, function(success, res, err)
        if cleanup_input and input_sub then
            os.remove(input_sub)
        end
        set_busy(false, "")

        if not success or not res then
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
                done_path = trim(line:sub(6))
            elseif line:sub(1, 6) == "ERROR\t" then
                err_text = trim(line:sub(7))
            elseif line:find("本地词库", 1, true) then
                used_local_dict = true
            end
        end

        if need_config then
            show_osd("请先在设置中填写 API Key（简繁中文互转无需 API）", 5)
            open_settings()
            return
        end

        if res.status == 0 and done_path and done_path ~= "" then
            mp.commandv("sub-add", done_path, "select")
            if used_local_dict then
                show_osd("本地 OpenCC 简繁转换完成，已自动加载字幕", 4)
            else
                show_osd("AI 字幕翻译完成，已自动加载字幕", 4)
            end
            return
        end

        local reason = err_text or trim(res.stderr or "")
        if reason == "" then
            reason = "退出码 " .. tostring(res.status)
        end
        msg.error("AI subtitle translation failed: " .. reason)
        show_osd("AI 字幕翻译失败: " .. reason, 6)
    end)
end

local function start_translate(explicit_sid_str)
    if state.busy then
        show_osd("AI 字幕翻译正在进行中，请稍候...", 3)
        return
    end

    local explicit_sid = tonumber(explicit_sid_str)
    local track, terr = find_target_track(explicit_sid)
    if not track then
        show_osd(terr or "未找到可翻译的字幕轨", 4)
        return
    end

    local paths = get_paths()
    local cfg = read_config(paths.config_path)
    local video_title = get_video_title()

    local ext_path = track["external-filename"]
    local is_local_ext = track.external and ext_path and ext_path ~= "" and
        (ext_path:match("^[a-zA-Z][a-zA-Z0-9+%-%.]*://") == nil)

    if is_local_ext then
        local ext = ext_path:match("(%.[^%.\\/]+)$")
        ext = ext and ext:lower() or ".srt"
        if ext ~= ".ass" and ext ~= ".ssa" and ext ~= ".vtt" and ext ~= ".srt" then
            ext = ".srt"
        end
        local output_sub = compute_output_path(paths, cfg, ext, track.id)
        run_helper_translate(paths, ext_path, output_sub, video_title, false)
        return
    end

    -- Embedded text subtitle: export full track to temporary .ass via built-in export-subtitle command
    set_busy(true, "提取字幕中...")
    show_osd("正在提取内封字幕...", 4)
    local temp_export = utils.join_path(
        paths.temp_root,
        string.format("mpv-ai-sub-export-%s-%d.ass", fnv1a_hex(tostring(os.time()) .. video_title), track.id)
    )
    local output_sub = compute_output_path(paths, cfg, ".ass", track.id)

    mp.command_native_async({ "export-subtitle", tostring(track.id), temp_export }, function(ok, _, e)
        if not ok then
            set_busy(false, "")
            os.remove(temp_export)
            show_osd("提取内封字幕失败: " .. tostring(e or "该轨道不支持导出"), 5)
            return
        end
        run_helper_translate(paths, temp_export, output_sub, video_title, true)
    end)
end

open_settings = function()
    if state.gui_open then
        show_osd("AI 字幕翻译设置窗口已打开", 2)
        return
    end

    local paths = get_paths()
    local tracks = collect_text_sub_tracks()
    local simple_tracks = {}
    for _, item in ipairs(tracks) do
        simple_tracks[#simple_tracks + 1] = {
            id = item.id,
            label = item.label,
        }
    end

    local tracks_file = utils.join_path(paths.temp_root, "mpv-ai-sub-tracks.json")
    local tf = io.open(tracks_file, "wb")
    if tf then
        tf:write(utils.format_json(simple_tracks) or "[]")
        tf:close()
    end

    state.gui_open = true
    mp.command_native_async({
        name = "subprocess",
        playback_only = false,
        capture_stdout = true,
        capture_stderr = true,
        args = {
            paths.helper_exe,
            "--gui",
            "--config", paths.config_path,
            "--tracks", tracks_file,
        },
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
            start_translate(sid and sid > 0 and tostring(sid) or nil)
        elseif res.status == 0 then
            show_osd("AI 字幕翻译设置已保存", 2.5)
        end
    end)
end

mp.register_script_message("ai-sub/settings", open_settings)
mp.register_script_message("ai-sub/translate", start_translate)
