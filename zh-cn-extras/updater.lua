--[[
mpv 简体中文汉化版 自动更新检查脚本 (Txyh-21/mpv)
- 启动后延迟 3 秒在后台通过原生 mpv-helper.exe updater --check 静默检查 GitHub Releases 最新版本（默认每 24 小时最多一次）
- 通过右键「工具 → 检查更新...」打开独立的 Windows 原生更新窗口：
  勾选/取消代理不会关闭界面，可直接点击检查更新并弹窗确认是否升级
]]

local mp = require "mp"
local msg = require "mp.msg"
local utils = require "mp.utils"
local options = require "mp.options"

package.path = mp.command_native({"expand-path", "~~/script-modules/?.lua"}) .. ";" .. package.path
local common = require "zh_common"

local REPO = "Txyh-21/mpv"
local MPV_DIR = common.get_exe_dir()
local HELPER_EXE = utils.join_path(MPV_DIR, "mpv-helper.exe")
local CACHE_PATH = mp.command_native({"expand-path", "~~/.last_update_check"})

local o = {
    auto_check = true,
    check_interval_hours = 24,
    -- 保留以下两项供 mp.options 读取 updater.conf 时不报 unknown key 警告（实际由 mpv-helper.exe 直接读取）
    use_proxy = false,
    proxy_url = "",
}

local function get_local_version()
    local ver = common.trim(common.read_file(utils.join_path(MPV_DIR, "version.txt")))
    return ver ~= "" and ver or nil
end

local function should_auto_check()
    if not o.auto_check then
        return false
    end
    local interval = tonumber(o.check_interval_hours) or 24
    if interval <= 0 then
        return true
    end
    local last = tonumber(common.trim(common.read_file(CACHE_PATH)))
    return not last or (os.time() - last) >= (interval * 3600)
end

local function handle_latest_tag(latest_tag)
    if not latest_tag or latest_tag == "" then
        return
    end
    common.write_file(CACHE_PATH, tostring(os.time()))
    local local_ver = get_local_version()
    if not local_ver or local_ver ~= latest_tag then
        mp.osd_message("发现新版本: " .. latest_tag .. "（可在右键「工具 → 检查更新...」中升级）", 5)
    end
end

local function silent_auto_check()
    if not common.file_exists(HELPER_EXE) then
        msg.verbose("Silent update check skipped: mpv-helper.exe not found")
        return
    end

    mp.command_native_async({
        name = "subprocess",
        playback_only = false,
        capture_stdout = true,
        capture_stderr = true,
        args = {
            HELPER_EXE,
            "updater",
            "--check",
            "--install-dir", MPV_DIR,
            "--repo", REPO,
        },
    }, function(success, res)
        if not success or not res or not res.stdout or res.stdout == "" then
            msg.verbose("Silent update check failed via helper")
            return
        end
        local kind, payload = res.stdout:match("^([A-Z]+)\t([^\r\n]*)")
        if kind == "OK" then
            handle_latest_tag(common.trim(payload))
        elseif kind == "RATELIMIT" then
            msg.warn("Update check rate limited (HTTP " .. tostring(payload) .. ")")
        else
            msg.verbose("Silent update check failed: " .. tostring(payload or res.stdout))
        end
    end)
end

local function open_updater_gui()
    if not common.file_exists(HELPER_EXE) then
        mp.osd_message("未找到更新助手 mpv-helper.exe，请从 Releases 手动下载", 4)
        return
    end

    local args = {
        HELPER_EXE,
        "updater",
        "--install-dir", MPV_DIR,
        "--repo", REPO,
        "--mpv-pid", tostring(mp.get_property_number("pid", 0)),
    }
    common.append_owner_hwnd(args)

    mp.command_native_async({
        name = "subprocess",
        playback_only = false,
        detach = true,
        args = args,
    }, function() end)
end

options.read_options(o, "updater")

mp.register_script_message("updater/open-gui", open_updater_gui)
-- Keep legacy message alias in case user has custom key bindings
mp.register_script_message("updater/check", open_updater_gui)

if should_auto_check() then
    mp.add_timeout(3, silent_auto_check)
end
