--[[
Windows 原生高清文件/文件夹/字幕选择与资源管理器工具脚本 (open_dialog.lua)
- 调用同目录下的原生轻量 Win32 助手 mpv-helper.exe dialog（毫秒级弹出、Per-Monitor V2 高 DPI、无任务栏多余图标）
- 打开文件支持多选，自动加入播放列表并播放；打开文件夹直接将该文件夹载入播放列表
- 加载外挂字幕支持多选，自动选中首个加载的字幕
- 支持「在资源管理器中显示当前文件」与「打开配置目录」
]]

local mp = require "mp"
local msg = require "mp.msg"
local utils = require "mp.utils"

package.path = mp.command_native({"expand-path", "~~/script-modules/?.lua"}) .. ";" .. package.path
local common = require "zh_common"

local HELPER_EXE = utils.join_path(common.get_exe_dir(), "mpv-helper.exe")

local function to_win_path(path)
    if not path or path == "" then
        return ""
    end
    local p = path:gsub("/", "\\")
    if p:match("^[A-Za-z]:$") then
        p = p .. "\\"
    end
    return p
end

local function get_current_local_file()
    local path = mp.get_property("path")
    if not path or path == "" or common.is_url(path) then
        return nil
    end
    local full = utils.join_path(mp.get_property("working-directory") or "", path)
    return to_win_path(full)
end

local function get_initial_dir()
    local full = get_current_local_file()
    if not full then
        return ""
    end
    local dir = select(1, utils.split_path(full))
    if not dir or dir == "" then
        return ""
    end
    dir = (dir:gsub("/", "\\"):gsub("\\+$", ""))
    if dir:match("^[A-Za-z]:$") then
        dir = dir .. "\\"
    end
    return dir
end

local function open_dialog(mode, on_lines)
    if not common.file_exists(HELPER_EXE) then
        msg.error("未找到原生文件对话框助手: " .. tostring(HELPER_EXE))
        mp.osd_message("未找到 mpv-helper.exe，请重新下载完整安装包", 4)
        return
    end

    local args = { HELPER_EXE, "dialog", mode }
    local init_dir = get_initial_dir()
    if init_dir ~= "" then
        args[#args + 1] = init_dir
    end
    common.append_owner_hwnd(args)

    mp.command_native_async({
        name = "subprocess",
        playback_only = false,
        capture_stdout = true,
        capture_stderr = true,
        args = args,
    }, function(success, res)
        if not success or not res or res.status ~= 0 then
            msg.warn("文件选择对话框异常退出: " .. tostring(res and (res.stderr or res.status) or "spawn failed"))
            mp.osd_message("打开文件对话框失败", 3)
            return
        end
        if not res.stdout or res.stdout == "" then
            return
        end
        local lines = {}
        for line in res.stdout:gmatch("[^\r\n]+") do
            local p = common.trim(line)
            if p ~= "" then
                lines[#lines + 1] = p
            end
        end
        if #lines > 0 then
            on_lines(lines)
        end
    end)
end

mp.register_script_message("open-dialog/files", function()
    open_dialog("files", function(files)
        mp.commandv("loadfile", files[1], "replace")
        for i = 2, #files do
            mp.commandv("loadfile", files[i], "append")
        end
    end)
end)

mp.register_script_message("open-dialog/folder", function()
    open_dialog("folder", function(lines)
        mp.commandv("loadfile", lines[1], "replace")
    end)
end)

mp.register_script_message("open-dialog/subtitles", function()
    if mp.get_property_bool("idle-active", true) then
        mp.osd_message("请先打开视频再加载外挂字幕", 3)
        return
    end
    open_dialog("subs", function(files)
        mp.commandv("sub-add", files[1], "select")
        for i = 2, #files do
            mp.commandv("sub-add", files[i], "auto")
        end
        local _, fname = utils.split_path(files[1])
        if #files == 1 then
            mp.osd_message("已加载外挂字幕：" .. tostring(fname or files[1]), 3)
        else
            mp.osd_message(string.format("已加载 %d 个外挂字幕，已选中：%s", #files, tostring(fname or files[1])), 3)
        end
    end)
end)

mp.register_script_message("open-dialog/reveal-file", function()
    local path = mp.get_property("path")
    if not path or path == "" or common.is_url(path) then
        mp.osd_message("当前没有可定位的本地文件", 3)
        return
    end
    local raw_full = utils.join_path(mp.get_property("working-directory") or "", path)
    if not common.file_exists(raw_full) then
        mp.osd_message("当前没有可定位的本地文件", 3)
        return
    end
    mp.command_native_async({
        name = "subprocess",
        playback_only = false,
        detach = true,
        args = { "explorer.exe", "/select," .. to_win_path(raw_full) },
    }, function() end)
end)

mp.register_script_message("open-dialog/open-config-dir", function()
    local cfg_dir = to_win_path(mp.command_native({"expand-path", "~~/"}))
    if cfg_dir == "" then
        cfg_dir = to_win_path(utils.join_path(common.get_exe_dir(), "portable_config"))
    end
    mp.command_native_async({
        name = "subprocess",
        playback_only = false,
        detach = true,
        args = { "explorer.exe", cfg_dir },
    }, function() end)
end)

local function run_assoc(action)
    if not common.file_exists(HELPER_EXE) then
        mp.osd_message("未找到 mpv-helper.exe，无法操作文件关联", 4)
        return
    end
    local args = { HELPER_EXE, "assoc", action }
    if action == "register" then
        args[#args + 1] = "--exe"
        args[#args + 1] = to_win_path(utils.join_path(common.get_exe_dir(), "mpv.exe"))
    end
    common.append_owner_hwnd(args)
    mp.command_native_async({
        name = "subprocess",
        playback_only = false,
        args = args,
    }, function() end)
end

mp.register_script_message("open-dialog/assoc-register", function()
    run_assoc("register")
end)

mp.register_script_message("open-dialog/assoc-unregister", function()
    run_assoc("unregister")
end)

local clip_seq = 0
local function take_screenshot_to_clipboard(flags)
    if not mp.get_property_native("current-tracks/video") then
        mp.osd_message("当前没有可截图的视频画面", 3)
        return
    end
    if not common.file_exists(HELPER_EXE) then
        mp.osd_message("未找到 mpv-helper.exe，无法复制到剪贴板", 4)
        return
    end
    clip_seq = clip_seq + 1
    local temp_root = ((os.getenv("TEMP") or os.getenv("TMP") or "."):gsub("[/\\]+$", ""))
    local tmp_png = utils.join_path(
        temp_root,
        string.format("mpv-clip-%d-%d-%d.png", mp.get_property_number("pid", 0), os.time(), clip_seq)
    )

    local ok = pcall(mp.command_native, { "screenshot-to-file", tmp_png, flags })
    if not ok or not common.file_exists(tmp_png) then
        os.remove(tmp_png)
        mp.osd_message("截图失败", 3)
        return
    end

    mp.command_native_async({
        name = "subprocess",
        playback_only = false,
        args = { HELPER_EXE, "clipboard-image", to_win_path(tmp_png), "--delete" },
    }, function(success, res)
        if success and res and res.status == 0 then
            mp.osd_message(flags == "video"
                and "已无字幕截图并复制到剪贴板"
                or "已截图并复制到剪贴板", 2.5)
        else
            os.remove(tmp_png)
            mp.osd_message("复制截图到剪贴板失败", 3)
        end
    end)
end

mp.register_script_message("open-dialog/screenshot-clipboard", function(mode)
    local flags = (mode == "video") and "video" or "subtitles"
    take_screenshot_to_clipboard(flags)
end)

mp.register_script_message("open-dialog/screenshot-smart", function()
    if not mp.get_property_native("current-tracks/video") then
        mp.osd_message("当前没有可截图的视频画面", 3)
        return
    end
    local include_subs = mp.get_property_bool("user-data/zh-prefs/screenshot-subtitles", true)
    local to_clipboard = mp.get_property_bool("user-data/zh-prefs/screenshot-clipboard", false)
    local flags = include_subs and "subtitles" or "video"
    if to_clipboard then
        take_screenshot_to_clipboard(flags)
    else
        mp.commandv("screenshot", flags)
    end
end)
