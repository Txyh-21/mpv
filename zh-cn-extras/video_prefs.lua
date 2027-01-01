--[[
播放器偏好持久化、播放体验增强与过期进度清理脚本 (video_prefs.lua)
1. 独立记忆每个视频的字幕大小（sub-scale / secondary-sub-scale）与字幕延迟（sub-delay / secondary-sub-delay），
   持久化到 portable_config/sub_scales.json，切视频不串味。
2. 全局记忆播放器音量、静音状态、长按右方向键倍速与自动跳过片头/片尾开关到 portable_config/global_prefs.json。
3. 长按右方向键临时倍速快进（默认 2.0x，松手自动恢复原速；短按仍为快进 5 秒），零播放/拖动开销。
4. 自动识别并跳过片头/片尾章节（OP / Opening / Intro / ED / Ending / 片头 / 片尾等），每章最多自动跳过一次，不干扰手动回看。
5. 同步并持久化 ModernZ 控制条布局与图标主题到 portable_config/script-opts/modernz.conf。
6. 启动时静默清理 watch_later 目录下超过 7 天未修改的过期进度文件。
]]

local mp = require "mp"
local msg = require "mp.msg"
local utils = require "mp.utils"

package.path = mp.command_native({"expand-path", "~~/script-modules/?.lua"}) .. ";" .. package.path
local common = require "zh_common"

local EXPIRE_SECONDS = 7 * 24 * 60 * 60
local MAX_SAVED_VIDEOS = 2000

local SUB_SCALES_PATH = mp.command_native({"expand-path", "~~/sub_scales.json"})
local GLOBAL_PREFS_PATH = mp.command_native({"expand-path", "~~/global_prefs.json"})
local MODERNZ_CONF_PATH = mp.command_native({"expand-path", "~~/script-opts/modernz.conf"})

local base_sub_scale = mp.get_property_number("sub-scale", 1.0)
local base_sec_scale = mp.get_property_number("secondary-sub-scale", 1.0)
local base_sub_delay = mp.get_property_number("sub-delay", 0.0)
local base_sec_delay = mp.get_property_number("secondary-sub-delay", 0.0)

local applying = false
local current_key = nil
local db = nil
local sub_save_timer = nil
local sub_dirty = false

local function round3(v)
    return math.floor(v * 1000 + 0.5) / 1000
end

local function approx_eq(a, b)
    return math.abs((a or 0) - (b or 0)) < 0.001
end

local function load_db()
    if db == nil then
        db = common.read_json(SUB_SCALES_PATH) or {}
    end
    return db
end

local function prune_db_if_needed(store)
    local entries = {}
    local count = 0
    for k, v in pairs(store) do
        count = count + 1
        entries[#entries + 1] = { key = k, ts = (type(v) == "table" and tonumber(v.ts)) or 0 }
    end
    if count <= MAX_SAVED_VIDEOS then
        return
    end
    table.sort(entries, function(a, b) return a.ts < b.ts end)
    for i = 1, count - MAX_SAVED_VIDEOS do
        store[entries[i].key] = nil
    end
end

local function save_db()
    local store = load_db()
    prune_db_if_needed(store)
    if not common.write_json(SUB_SCALES_PATH, store) then
        msg.warn("无法写入字幕偏好记忆文件: " .. tostring(SUB_SCALES_PATH))
    end
end

local function flush_sub_prefs()
    if sub_save_timer then
        sub_save_timer:kill()
        sub_save_timer = nil
    end
    if not sub_dirty then
        return
    end
    sub_dirty = false
    save_db()
end

local function get_video_key()
    local path = mp.get_property("path")
    if not path or path == "" then
        return nil
    end
    if common.is_url(path) then
        return path
    end
    local full = utils.join_path(mp.get_property("working-directory") or "", path)
    -- Windows 路径统一反斜杠并小写驱动器盘符，保持与历史 sub_scales.json 键格式兼容
    full = full:gsub("/", "\\")
    full = full:gsub("^([A-Z]):", function(drive) return drive:lower() .. ":" end)
    return full
end

local function apply_video_sub_prefs()
    flush_sub_prefs()
    current_key = get_video_key()
    local store = load_db()
    local entry = current_key and store[current_key] or nil

    local target_sub = (type(entry) == "table" and tonumber(entry.sub_scale)) or base_sub_scale
    local target_sec = (type(entry) == "table" and tonumber(entry.sec_scale)) or base_sec_scale
    local target_delay = (type(entry) == "table" and tonumber(entry.sub_delay)) or base_sub_delay
    local target_sec_delay = (type(entry) == "table" and tonumber(entry.sec_delay)) or base_sec_delay

    applying = true
    if not approx_eq(mp.get_property_number("sub-scale", base_sub_scale), target_sub) then
        mp.set_property_number("sub-scale", target_sub)
    end
    if not approx_eq(mp.get_property_number("secondary-sub-scale", base_sec_scale), target_sec) then
        mp.set_property_number("secondary-sub-scale", target_sec)
    end
    if not approx_eq(mp.get_property_number("sub-delay", base_sub_delay), target_delay) then
        mp.set_property_number("sub-delay", target_delay)
    end
    if not approx_eq(mp.get_property_number("secondary-sub-delay", base_sec_delay), target_sec_delay) then
        mp.set_property_number("secondary-sub-delay", target_sec_delay)
    end
    applying = false
end

local function on_sub_pref_changed()
    if applying or not current_key then
        return
    end
    local cur_sub = round3(mp.get_property_number("sub-scale", base_sub_scale))
    local cur_sec = round3(mp.get_property_number("secondary-sub-scale", base_sec_scale))
    local cur_delay = round3(mp.get_property_number("sub-delay", base_sub_delay))
    local cur_sec_delay = round3(mp.get_property_number("secondary-sub-delay", base_sec_delay))
    local store = load_db()

    if approx_eq(cur_sub, base_sub_scale)
        and approx_eq(cur_sec, base_sec_scale)
        and approx_eq(cur_delay, base_sub_delay)
        and approx_eq(cur_sec_delay, base_sec_delay)
    then
        if store[current_key] ~= nil then
            store[current_key] = nil
            sub_dirty = true
        end
    else
        local entry = {
            sub_scale = cur_sub,
            sec_scale = cur_sec,
            ts = os.time(),
        }
        if not approx_eq(cur_delay, base_sub_delay) then
            entry.sub_delay = cur_delay
        end
        if not approx_eq(cur_sec_delay, base_sec_delay) then
            entry.sec_delay = cur_sec_delay
        end
        store[current_key] = entry
        sub_dirty = true
    end

    if sub_dirty then
        if sub_save_timer then
            sub_save_timer:kill()
        end
        sub_save_timer = mp.add_timeout(0.25, flush_sub_prefs)
    end
end

-- 启动时清理超过 7 天的过期 watch_later 文件（配合 C 层 7 天过期判断，保持目录整洁）
local function cleanup_expired_watch_later()
    local wl_dir = mp.get_property("watch-later-directory")
    wl_dir = mp.command_native({"expand-path", (wl_dir and wl_dir ~= "") and wl_dir or "~~state/watch_later"})
    if not wl_dir or wl_dir == "" then
        return
    end
    local files = utils.readdir(wl_dir, "files")
    if type(files) ~= "table" then
        return
    end
    local now = os.time()
    for _, name in ipairs(files) do
        local full = utils.join_path(wl_dir, name)
        local info = utils.file_info(full)
        if info and info.mtime and (now - info.mtime) > EXPIRE_SECONDS then
            os.remove(full)
        end
    end
end

-- 全局偏好持久化 (portable_config/global_prefs.json)
local global_prefs = {
    hold_speed = 2.0,
    auto_skip_oped = true,
    single_instance = true,
    pause_on_minimize = true,
    screenshot_subtitles = true,
    screenshot_clipboard = false,
    interpolation = false,
}
local global_applying = false
local global_save_timer = nil
local global_dirty = false

-- 与 osdep/main-fn-win.c 完全一致的 32 位 FNV-1a 路径哈希（使用拆分乘法避免 IEEE-754 53 位尾数精度损失）
local function fnv1a_32_norm_dir(dir)
    local s = (dir or ""):gsub("[/\\]+$", "")
    local hash = 2166136261
    for i = 1, #s do
        local b = s:byte(i)
        if b == 47 then -- '/'
            b = 92      -- '\'
        elseif b >= 65 and b <= 90 then -- 'A'..'Z'
            b = b + 32
        end
        local xor, bit_val = 0, 1
        local a, c = hash, b
        for _ = 1, 32 do
            if (a % 2) ~= (c % 2) then
                xor = xor + bit_val
            end
            a = math.floor(a / 2)
            c = math.floor(c / 2)
            bit_val = bit_val * 2
        end
        -- 16777619 = 2^24 + 403；按位拆分保证 mod 2^32 与 C uint32_t 逐位一致
        hash = ((xor % 256) * 16777216 + xor * 403) % 4294967296
    end
    return string.format("%08x", hash)
end

local SINGLE_PIPE_NAME = "\\\\.\\pipe\\mpv-zh-single-" .. fnv1a_32_norm_dir(common.get_exe_dir())

local function apply_interpolation(enabled)
    if enabled then
        mp.set_property("video-sync", "display-resample")
        mp.set_property_bool("interpolation", true)
    else
        mp.set_property_bool("interpolation", false)
        if mp.get_property("video-sync") == "display-resample" then
            mp.set_property("video-sync", "audio")
        end
    end
end

local function sync_pref_user_data()
    mp.set_property_number("user-data/zh-prefs/hold-speed", global_prefs.hold_speed)
    mp.set_property_bool("user-data/zh-prefs/auto-skip-oped", global_prefs.auto_skip_oped)
    mp.set_property_bool("user-data/zh-prefs/single-instance", global_prefs.single_instance)
    mp.set_property_bool("user-data/zh-prefs/pause-on-minimize", global_prefs.pause_on_minimize)
    mp.set_property_bool("user-data/zh-prefs/screenshot-subtitles", global_prefs.screenshot_subtitles)
    mp.set_property_bool("user-data/zh-prefs/screenshot-clipboard", global_prefs.screenshot_clipboard)
    mp.set_property_bool("user-data/zh-prefs/interpolation", global_prefs.interpolation)
end

local function load_global_prefs()
    local parsed = common.read_json(GLOBAL_PREFS_PATH)
    local has_saved_interp = false
    if parsed then
        global_applying = true
        if type(parsed.volume) == "number" then
            mp.set_property_number("volume", parsed.volume)
        end
        if type(parsed.mute) == "boolean" then
            mp.set_property_bool("mute", parsed.mute)
        end
        if type(parsed.hold_speed) == "number" and (parsed.hold_speed == 0 or (parsed.hold_speed >= 1.25 and parsed.hold_speed <= 8.0)) then
            global_prefs.hold_speed = round3(parsed.hold_speed)
        end
        if type(parsed.auto_skip_oped) == "boolean" then
            global_prefs.auto_skip_oped = parsed.auto_skip_oped
        end
        if type(parsed.single_instance) == "boolean" then
            global_prefs.single_instance = parsed.single_instance
        end
        if type(parsed.pause_on_minimize) == "boolean" then
            global_prefs.pause_on_minimize = parsed.pause_on_minimize
        end
        if type(parsed.screenshot_subtitles) == "boolean" then
            global_prefs.screenshot_subtitles = parsed.screenshot_subtitles
        end
        if type(parsed.screenshot_clipboard) == "boolean" then
            global_prefs.screenshot_clipboard = parsed.screenshot_clipboard
        end
        if type(parsed.interpolation) == "boolean" then
            global_prefs.interpolation = parsed.interpolation
            has_saved_interp = true
            apply_interpolation(global_prefs.interpolation)
        end
        global_applying = false
    end
    if not has_saved_interp then
        global_prefs.interpolation = mp.get_property_bool("interpolation", false)
    end
    sync_pref_user_data()
end

local function flush_global_prefs()
    if global_save_timer then
        global_save_timer:kill()
        global_save_timer = nil
    end
    if not global_dirty then
        return
    end
    global_dirty = false
    local vol = mp.get_property_number("volume")
    if not vol then
        return
    end
    common.write_json(GLOBAL_PREFS_PATH, {
        volume = round3(vol),
        mute = mp.get_property_bool("mute", false),
        hold_speed = global_prefs.hold_speed,
        auto_skip_oped = global_prefs.auto_skip_oped,
        single_instance = global_prefs.single_instance,
        pause_on_minimize = global_prefs.pause_on_minimize,
        screenshot_subtitles = global_prefs.screenshot_subtitles,
        screenshot_clipboard = global_prefs.screenshot_clipboard,
        interpolation = global_prefs.interpolation,
    })
end

local function schedule_global_prefs_save()
    if global_applying then
        return
    end
    global_dirty = true
    if global_save_timer then
        global_save_timer:kill()
    end
    global_save_timer = mp.add_timeout(0.3, flush_global_prefs)
end

-- 长按右方向键临时倍速快进（短按快进 5 秒，松手自动恢复原速）
local HOLD_DELAY_SEC = 0.28
local hold_state = {
    timer = nil,
    active = false,
    saved_speed = 1.0,
}

local function cancel_hold_timer()
    if hold_state.timer then
        hold_state.timer:kill()
        hold_state.timer = nil
    end
end

local function restore_hold_speed()
    cancel_hold_timer()
    if not hold_state.active then
        return
    end
    hold_state.active = false
    local target = hold_state.saved_speed or 1.0
    if target <= 0 then
        target = 1.0
    end
    mp.set_property_number("speed", target)
end

local function on_right_hold(info)
    local ev = (type(info) == "table" and info.event) or "press"
    local canceled = type(info) == "table" and info.canceled == true
    local hs = global_prefs.hold_speed or 0

    -- 未启用长按倍速、处于暂停或空闲状态时，退化为普通快进 5 秒
    local allow_hold = hs > 1.0
        and not mp.get_property_bool("idle-active", true)
        and not mp.get_property_bool("pause", false)
        and not (mp.get_property_bool("current-tracks/video/image", false)
                 and not mp.get_property_bool("current-tracks/audio/selected", false))

    if ev == "press" then
        mp.commandv("seek", "5")
        return
    end

    if not allow_hold and not hold_state.active and not hold_state.timer then
        if ev == "down" or ev == "repeat" then
            mp.commandv("seek", "5")
        end
        return
    end

    if ev == "down" then
        cancel_hold_timer()
        hold_state.timer = mp.add_timeout(HOLD_DELAY_SEC, function()
            hold_state.timer = nil
            if mp.get_property_bool("pause", false) or mp.get_property_bool("idle-active", true) then
                return
            end
            hold_state.saved_speed = mp.get_property_number("speed", 1.0)
            hold_state.active = true
            mp.set_property_number("speed", hs)
        end)
    elseif ev == "repeat" then
        -- 等待阈值或倍速快进中均不做重复 seek
        return
    elseif ev == "up" then
        if hold_state.active then
            restore_hold_speed()
        else
            cancel_hold_timer()
            if not canceled then
                mp.commandv("seek", "5")
            end
        end
    end
end

mp.add_key_binding(nil, "right-hold", on_right_hold, { complex = true })

mp.register_script_message("video-prefs/set-hold-speed", function(val)
    local num = tonumber(val)
    if not num or (num ~= 0 and (num < 1.25 or num > 8.0)) then
        return
    end
    restore_hold_speed()
    global_prefs.hold_speed = round3(num)
    sync_pref_user_data()
    global_dirty = true
    flush_global_prefs()
end)

-- 自动跳过片头 / 片尾章节（OP / ED）
local MIN_VIDEO_DURATION_FOR_SKIP = 240 -- 至少 4 分钟视频才启用自动跳过，避免误跳短片/MV
local MIN_OPED_DURATION = 5
local MAX_OPED_DURATION = 210 -- 3.5 分钟上限，防止误标正文大章节被跳过
local skipped_chapters = {}

local function classify_oped_title(raw_title)
    if type(raw_title) ~= "string" then
        return nil
    end
    local s = common.trim(raw_title):lower()
    if s == "" then
        return nil
    end
    -- 去掉常见首尾括号与分隔符
    s = s:gsub("^[%[%(【（_%-:%s]+", ""):gsub("[%])】）_%-:%s]+$", "")
    if s == "" then
        return nil
    end

    -- OP / 片头识别
    if s:match("^op%s*%d*$")
        or s:match("^op%s*[:%-–/]")
        or s:match("^ncop%s*%d*$")
        or s:match("^opening%f[%W]")
        or s:match("^intro%f[%W]")
        or s:find("片头", 1, true)
        or s:find("片頭", 1, true)
        or s:find("主题曲", 1, true)
        or s:find("主題曲", 1, true)
        or s:find("オープニング", 1, true)
        or s:find("オプニング", 1, true)
    then
        return "op"
    end

    -- ED / 片尾 / 下集预告识别
    if s:match("^ed%s*%d*$")
        or s:match("^ed%s*[:%-–/]")
        or s:match("^nced%s*%d*$")
        or s:match("^ending%f[%W]")
        or s:match("^outro%f[%W]")
        or s:match("^end%s+credits%f[%W]")
        or s == "credits"
        or s:match("^preview%f[%W]")
        or s:match("^next%s+episode%f[%W]")
        or s:find("片尾", 1, true)
        or s:find("下集预告", 1, true)
        or s:find("下集預告", 1, true)
        or s:find("次回予告", 1, true)
        or s:find("エンディング", 1, true)
    then
        return "ed"
    end

    return nil
end

local function skip_chapter_at(ch_idx, chapters, duration, is_auto)
    if not ch_idx or ch_idx < 0 or type(chapters) ~= "table" then
        return false
    end
    local chap = chapters[ch_idx + 1]
    if not chap then
        return false
    end
    local chap_start = tonumber(chap.time) or 0
    local next_chap = chapters[ch_idx + 2]
    local chap_end = (next_chap and tonumber(next_chap.time)) or duration or 0
    local chap_dur = chap_end - chap_start

    local kind = classify_oped_title(chap.title)
    if is_auto then
        if not kind then
            return false
        end
        if not duration or duration < MIN_VIDEO_DURATION_FOR_SKIP then
            return false
        end
        if chap_dur < MIN_OPED_DURATION or chap_dur > MAX_OPED_DURATION then
            return false
        end
        if skipped_chapters[ch_idx] then
            return false
        end
        skipped_chapters[ch_idx] = true
    end

    local target
    if next_chap and tonumber(next_chap.time) then
        target = tonumber(next_chap.time)
    elseif duration and duration > 1 then
        target = math.max(chap_start, duration - 0.5)
    else
        return false
    end

    mp.set_property_number("time-pos", target)
    return true
end

local function check_auto_skip_oped(ch)
    if not global_prefs.auto_skip_oped then
        return
    end
    local idx = ch
    if idx == nil then
        idx = mp.get_property_number("chapter")
    end
    if not idx or idx < 0 then
        return
    end
    local chapters = mp.get_property_native("chapter-list")
    local duration = mp.get_property_number("duration")
    if type(chapters) ~= "table" or #chapters < 2 then
        return
    end
    skip_chapter_at(idx, chapters, duration, true)
end

mp.register_script_message("video-prefs/toggle-auto-skip-oped", function()
    global_prefs.auto_skip_oped = not global_prefs.auto_skip_oped
    sync_pref_user_data()
    global_dirty = true
    flush_global_prefs()
    if global_prefs.auto_skip_oped then
        check_auto_skip_oped(nil)
    end
end)

mp.register_script_message("video-prefs/skip-oped", function()
    local chapters = mp.get_property_native("chapter-list")
    local duration = mp.get_property_number("duration")
    if type(chapters) ~= "table" or #chapters < 2 then
        mp.osd_message("当前视频没有章节信息", 2)
        return
    end
    local idx = mp.get_property_number("chapter", 0)
    if not skip_chapter_at(idx, chapters, duration, false) then
        mp.osd_message("已在最后一个章节", 2)
    end
end)

-- ModernZ 布局与图标主题持久化 (portable_config/script-opts/modernz.conf)
local function read_conf_value(content, key)
    if not content then
        return nil
    end
    for line in content:gmatch("[^\r\n]+") do
        local stripped = common.trim(line)
        if stripped ~= "" and stripped:sub(1, 1) ~= "#" then
            local k, v = stripped:match("^([^=%s]+)%s*=%s*(.*)$")
            if k == key then
                return common.trim(v)
            end
        end
    end
    return nil
end

local function persist_conf_value(key, value)
    local content = common.read_file(MODERNZ_CONF_PATH) or ""
    local lines = {}
    local found = false

    for line in (content .. "\n"):gmatch("(.-)\r?\n") do
        lines[#lines + 1] = line
    end
    if #lines > 0 and lines[#lines] == "" then
        table.remove(lines)
    end

    for i, line in ipairs(lines) do
        local stripped = common.trim(line)
        if stripped ~= "" and stripped:sub(1, 1) ~= "#" then
            if stripped:match("^([^=%s]+)%s*=") == key then
                lines[i] = key .. "=" .. value
                found = true
                break
            end
        end
    end

    if not found then
        lines[#lines + 1] = key .. "=" .. value
    end

    common.write_file(MODERNZ_CONF_PATH, table.concat(lines, "\n") .. "\n")
end

local function sync_modernz_state()
    local content = common.read_file(MODERNZ_CONF_PATH)
    mp.set_property_native("user-data/modernz/layout", read_conf_value(content, "layout") or "default")
    mp.set_property_native("user-data/modernz/icon-theme", read_conf_value(content, "icon_theme") or "fluent")
end

local function apply_modernz_opt(opt_key, user_data_key, raw_val)
    local val = common.trim(raw_val)
    if val == "" then
        return
    end
    mp.commandv("no-osd", "change-list", "script-opts", "append", "modernz-" .. opt_key .. "=" .. val)
    mp.set_property_native("user-data/modernz/" .. user_data_key, val)
    persist_conf_value(opt_key, val)
end

mp.register_script_message("modernz-ui/set-layout", function(layout)
    apply_modernz_opt("layout", "layout", layout)
end)

mp.register_script_message("modernz-ui/set-icon-theme", function(theme)
    apply_modernz_opt("icon_theme", "icon-theme", theme)
end)

-- 单实例模式运行时热启停（配合 osdep/main-fn-win.c 启动前无闪烁转发）
mp.register_script_message("video-prefs/toggle-single-instance", function()
    global_prefs.single_instance = not global_prefs.single_instance
    sync_pref_user_data()
    global_dirty = true
    flush_global_prefs()
    local cur_ipc = mp.get_property("input-ipc-server", "")
    if global_prefs.single_instance then
        if cur_ipc == "" then
            mp.set_property("input-ipc-server", SINGLE_PIPE_NAME)
        end
    else
        if cur_ipc == SINGLE_PIPE_NAME then
            mp.set_property("input-ipc-server", "")
        end
    end
end)

-- 最小化时自动暂停 / 恢复窗口时自动续播（纯音频不误停，且尊重手动暂停）
local minimize_auto_paused = false

local function is_playing_video_track()
    return mp.get_property_bool("current-tracks/video/selected", false)
        and not mp.get_property_bool("current-tracks/video/image", false)
end

local function on_window_minimized(_, minimized)
    if minimized then
        if global_prefs.pause_on_minimize
            and not mp.get_property_bool("idle-active", true)
            and not mp.get_property_bool("pause", false)
            and is_playing_video_track()
        then
            minimize_auto_paused = true
            mp.set_property_bool("pause", true)
        end
    else
        if minimize_auto_paused then
            minimize_auto_paused = false
            if global_prefs.pause_on_minimize
                and not mp.get_property_bool("idle-active", true)
                and mp.get_property_bool("pause", false)
            then
                mp.set_property_bool("pause", false)
            end
        end
    end
end

mp.register_script_message("video-prefs/toggle-pause-on-minimize", function()
    global_prefs.pause_on_minimize = not global_prefs.pause_on_minimize
    if not global_prefs.pause_on_minimize then
        minimize_auto_paused = false
    end
    sync_pref_user_data()
    global_dirty = true
    flush_global_prefs()
end)

mp.register_script_message("video-prefs/toggle-screenshot-subtitles", function()
    global_prefs.screenshot_subtitles = not global_prefs.screenshot_subtitles
    sync_pref_user_data()
    global_dirty = true
    flush_global_prefs()
end)

mp.register_script_message("video-prefs/set-screenshot-clipboard", function(val)
    local enabled = (val == "true" or val == "yes" or val == "1")
    if global_prefs.screenshot_clipboard == enabled then
        return
    end
    global_prefs.screenshot_clipboard = enabled
    sync_pref_user_data()
    global_dirty = true
    flush_global_prefs()
end)

mp.register_script_message("video-prefs/toggle-interpolation", function()
    global_prefs.interpolation = not global_prefs.interpolation
    apply_interpolation(global_prefs.interpolation)
    sync_pref_user_data()
    global_dirty = true
    flush_global_prefs()
end)

local function on_file_loaded()
    skipped_chapters = {}
    minimize_auto_paused = false
    apply_video_sub_prefs()
    mp.add_timeout(0.15, function()
        check_auto_skip_oped(nil)
    end)
end

local function on_end_file()
    restore_hold_speed()
    minimize_auto_paused = false
    flush_sub_prefs()
    current_key = nil
    skipped_chapters = {}
end

local function on_shutdown()
    restore_hold_speed()
    flush_sub_prefs()
    flush_global_prefs()
end

load_global_prefs()
sync_modernz_state()

mp.register_event("file-loaded", on_file_loaded)
mp.register_event("end-file", on_end_file)
mp.register_event("shutdown", on_shutdown)
mp.observe_property("sub-scale", "number", on_sub_pref_changed)
mp.observe_property("secondary-sub-scale", "number", on_sub_pref_changed)
mp.observe_property("sub-delay", "number", on_sub_pref_changed)
mp.observe_property("secondary-sub-delay", "number", on_sub_pref_changed)
mp.observe_property("volume", "number", schedule_global_prefs_save)
mp.observe_property("mute", "bool", schedule_global_prefs_save)
mp.observe_property("pause", "bool", function(_, paused)
    if paused then
        restore_hold_speed()
    else
        minimize_auto_paused = false
    end
end)
mp.observe_property("window-minimized", "bool", on_window_minimized)
mp.observe_property("chapter", "number", function(_, ch)
    check_auto_skip_oped(ch)
end)

mp.add_timeout(2, cleanup_expired_watch_later)
