--[[
Windows 原生高清「打开文件 / 打开文件夹」对话框脚本 (open_dialog.lua)
- 调用同目录下的原生轻量 Win32 助手 mpv-helper.exe dialog（毫秒级弹出、Per-Monitor V2 高 DPI、无任务栏多余图标）
- 打开文件支持多选，自动加入播放列表并播放；打开文件夹直接将该文件夹载入播放列表
]]

local mp = require "mp"
local msg = require "mp.msg"
local utils = require "mp.utils"

package.path = mp.command_native({"expand-path", "~~/script-modules/?.lua"}) .. ";" .. package.path
local common = require "zh_common"

local HELPER_EXE = utils.join_path(common.get_exe_dir(), "mpv-helper.exe")

local function get_initial_dir()
    local path = mp.get_property("path")
    if not path or path == "" or common.is_url(path) then
        return ""
    end
    local full = utils.join_path(mp.get_property("working-directory") or "", path)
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
