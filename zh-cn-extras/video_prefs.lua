--[[
每个视频独立记忆字幕大小 + 启动时自动清理超过 7 天的播放进度缓存 (video_prefs.lua)
1. 独立记忆每个视频的 sub-scale（以及 secondary-sub-scale）并持久化到 portable_config/sub_scales.json：
   - 为视频 A 调大/调小字幕后，立即只记录视频 A 的字幕大小；
   - 切到未调整过的视频 B 时，自动恢复默认基准字幕大小（不会串味）；
   - 再次打开视频 A（即使超过 7 天或播完重看）仍恢复视频 A 的专属字幕大小。
2. 启动时在后台静默清理 watch_later 目录下超过 7 天未修改的过期进度文件。
]]

local mp = require "mp"
local msg = require "mp.msg"
local utils = require "mp.utils"

local EXPIRE_SECONDS = 7 * 24 * 60 * 60
local MAX_SAVED_VIDEOS = 2000

local base_sub_scale = mp.get_property_number("sub-scale", 1.0)
local base_sec_scale = mp.get_property_number("secondary-sub-scale", 1.0)

local applying = false
local current_key = nil
local db = nil

local function round3(v)
    return math.floor(v * 1000 + 0.5) / 1000
end

local function approx_eq(a, b)
    return math.abs((a or 0) - (b or 0)) < 0.001
end

local function get_db_path()
    return mp.command_native({"expand-path", "~~/sub_scales.json"})
end

local function load_db()
    if db ~= nil then
        return db
    end
    local f = io.open(get_db_path(), "r")
    if not f then
        db = {}
        return db
    end
    local raw = f:read("*a")
    f:close()
    local parsed = utils.parse_json(raw or "")
    if type(parsed) == "table" then
        db = parsed
    else
        db = {}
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
    local to_remove = count - MAX_SAVED_VIDEOS
    for i = 1, to_remove do
        store[entries[i].key] = nil
    end
end

local function save_db()
    local store = load_db()
    prune_db_if_needed(store)
    local encoded = utils.format_json(store)
    if not encoded then
        return
    end
    local f = io.open(get_db_path(), "w")
    if not f then
        msg.warn("无法写入字幕大小记忆文件: " .. tostring(get_db_path()))
        return
    end
    f:write(encoded)
    f:close()
end

local function get_video_key()
    local path = mp.get_property("path")
    if not path or path == "" then
        return nil
    end
    -- 网络流或本地路径规范化
    if path:match("^[a-zA-Z][a-zA-Z0-9+.-]*://") then
        return path
    end
    local wd = mp.get_property("working-directory") or ""
    local full = utils.join_path(wd, path)
    -- Windows 路径统一反斜杠并小写驱动器盘符，避免同一文件因大小写不同产生重复键
    full = full:gsub("/", "\\")
    full = full:gsub("^([A-Z]):", function(drive) return drive:lower() .. ":" end)
    return full
end

local function on_file_loaded()
    current_key = get_video_key()
    local store = load_db()
    local entry = current_key and store[current_key] or nil

    local target_sub = (type(entry) == "table" and tonumber(entry.sub_scale)) or base_sub_scale
    local target_sec = (type(entry) == "table" and tonumber(entry.sec_scale)) or base_sec_scale

    applying = true
    if not approx_eq(mp.get_property_number("sub-scale", base_sub_scale), target_sub) then
        mp.set_property_number("sub-scale", target_sub)
    end
    if not approx_eq(mp.get_property_number("secondary-sub-scale", base_sec_scale), target_sec) then
        mp.set_property_number("secondary-sub-scale", target_sec)
    end
    applying = false
end

local function on_scale_changed()
    if applying or not current_key then
        return
    end
    local cur_sub = round3(mp.get_property_number("sub-scale", base_sub_scale))
    local cur_sec = round3(mp.get_property_number("secondary-sub-scale", base_sec_scale))
    local store = load_db()

    if approx_eq(cur_sub, base_sub_scale) and approx_eq(cur_sec, base_sec_scale) then
        if store[current_key] ~= nil then
            store[current_key] = nil
            save_db()
        end
    else
        store[current_key] = {
            sub_scale = cur_sub,
            sec_scale = cur_sec,
            ts = os.time(),
        }
        save_db()
    end
end

local function on_end_file()
    current_key = nil
end

-- 启动时清理超过 7 天的过期 watch_later 文件（配合 C 层 7 天过期判断，保持目录整洁）
local function cleanup_expired_watch_later()
    local wl_dir = mp.get_property("watch-later-directory")
    if wl_dir and wl_dir ~= "" then
        wl_dir = mp.command_native({"expand-path", wl_dir})
    else
        wl_dir = mp.command_native({"expand-path", "~~state/watch_later"})
    end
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

-- 全局记住播放器音量大小与静音状态 (portable_config/global_prefs.json)
local global_applying = false
local global_save_timer = nil
local global_dirty = false

local function get_global_prefs_path()
    return mp.command_native({"expand-path", "~~/global_prefs.json"})
end

local function load_global_prefs()
    local f = io.open(get_global_prefs_path(), "r")
    if not f then
        return
    end
    local raw = f:read("*a")
    f:close()
    local parsed = utils.parse_json(raw or "")
    if type(parsed) ~= "table" then
        return
    end
    global_applying = true
    if type(parsed.volume) == "number" then
        mp.set_property_number("volume", parsed.volume)
    end
    if type(parsed.mute) == "boolean" then
        mp.set_property_bool("mute", parsed.mute)
    end
    global_applying = false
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
    local mute = mp.get_property_bool("mute", false)
    if not vol then
        return
    end
    local encoded = utils.format_json({
        volume = round3(vol),
        mute = mute,
    })
    if not encoded then
        return
    end
    local f = io.open(get_global_prefs_path(), "w")
    if f then
        f:write(encoded)
        f:close()
    end
end

local function on_global_audio_changed()
    if global_applying then
        return
    end
    global_dirty = true
    if global_save_timer then
        global_save_timer:kill()
    end
    global_save_timer = mp.add_timeout(0.3, flush_global_prefs)
end

load_global_prefs()

mp.register_event("file-loaded", on_file_loaded)
mp.register_event("end-file", on_end_file)
mp.register_event("shutdown", flush_global_prefs)
mp.observe_property("sub-scale", "number", on_scale_changed)
mp.observe_property("secondary-sub-scale", "number", on_scale_changed)
mp.observe_property("volume", "number", on_global_audio_changed)
mp.observe_property("mute", "bool", on_global_audio_changed)

mp.add_timeout(2, cleanup_expired_watch_later)
