--[[
mpv 简体中文汉化版 自动更新检查脚本 (Txyh-21/mpv)
- 启动后延迟 3 秒在后台静默检查 GitHub Releases 最新版本（默认每 24 小时最多自动检查一次）
- 通过右键「工具 → 检查更新...」打开独立的 Windows 原生更新窗口：
  勾选/取消代理不会关闭界面，可直接点击检查更新并弹窗确认是否升级
]]

local mp = require "mp"
local msg = require "mp.msg"
local utils = require "mp.utils"
local options = require "mp.options"

local REPO = "Txyh-21/mpv"
local LATEST_WEB_URL = "https://github.com/" .. REPO .. "/releases/latest"

local o = {
    auto_check = true,
    check_interval_hours = 24,
    use_proxy = false,
    proxy_url = "",
}

local function trim(s)
    return ((s or ""):gsub("^%s+", ""):gsub("%s+$", ""))
end

local function get_mpv_dir()
    local exec_path = mp.command_native({"expand-path", "~~exe_dir/"})
    if exec_path and exec_path ~= "" then
        local dir = (exec_path:gsub("[/\\]+$", ""))
        if dir:match("^[a-zA-Z]:$") then
            return dir .. "\\"
        end
        return dir
    end
    local cfg = mp.command_native({"expand-path", "~~/"})
    if cfg and cfg ~= "" then
        local dir = (cfg:gsub("[/\\]+$", ""):gsub("[/\\]portable_config$", ""))
        if dir:match("^[a-zA-Z]:$") then
            return dir .. "\\"
        end
        return dir
    end
    return "."
end

local function get_cache_path()
    return mp.command_native({"expand-path", "~~/.last_update_check"})
end

local function read_file(path)
    local f = io.open(path, "r")
    if not f then
        return nil
    end
    local content = f:read("*a")
    f:close()
    return content
end

local function write_file(path, content)
    local f = io.open(path, "w")
    if not f then
        return false
    end
    f:write(content)
    f:close()
    return true
end

local function get_local_version()
    local ver = read_file(get_mpv_dir() .. "/version.txt")
    if ver then
        ver = trim(ver)
        if ver ~= "" then
            return ver
        end
    end
    return nil
end

local function detect_windows_system_proxy(callback)
    mp.command_native_async({
        name = "subprocess",
        playback_only = false,
        capture_stdout = true,
        capture_stderr = true,
        args = {
            "reg", "query",
            "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings",
        },
    }, function(success, res)
        if not success or not res or res.status ~= 0 or not res.stdout then
            callback(nil)
            return
        end
        local enabled = res.stdout:match("ProxyEnable%s+REG_DWORD%s+0x([0-9a-fA-F]+)")
        if not enabled or tonumber(enabled, 16) == 0 then
            callback(nil)
            return
        end
        local server = trim(res.stdout:match("ProxyServer%s+REG_SZ%s+([^\r\n]+)"))
        if server == "" then
            callback(nil)
            return
        end
        local https_p = server:match("https=([^;]+)")
        local http_p = server:match("http=([^;]+)")
        local chosen = trim(https_p or http_p or server)
        if not chosen:match("^%a+://") then
            chosen = "http://" .. chosen
        end
        callback(chosen)
    end)
end

local function resolve_proxy(callback)
    if not o.use_proxy then
        callback(nil)
        return
    end
    local custom = trim(o.proxy_url)
    if custom ~= "" then
        callback(custom)
        return
    end
    detect_windows_system_proxy(callback)
end

local function should_auto_check()
    if not o.auto_check then
        return false
    end
    local interval = tonumber(o.check_interval_hours) or 24
    if interval <= 0 then
        return true
    end
    local last = tonumber(trim(read_file(get_cache_path())))
    if not last then
        return true
    end
    return (os.time() - last) >= (interval * 3600)
end

local function file_exists(path)
    local f = io.open(path, "r")
    if f then
        f:close()
        return true
    end
    return false
end

local function handle_latest_tag(latest_tag)
    if not latest_tag or latest_tag == "" then
        return
    end
    write_file(get_cache_path(), tostring(os.time()))
    local local_ver = get_local_version()
    if not local_ver or local_ver ~= latest_tag then
        mp.osd_message("发现新版本: " .. latest_tag .. "（可在右键「工具 → 检查更新...」中升级）", 5)
    end
end

local function silent_auto_check()
    local mpv_dir = get_mpv_dir()
    local gui_exe = mpv_dir .. "\\mpv-updater-gui.exe"

    -- Fast path: single native WinHTTP check via mpv-updater-gui.exe --check
    -- (reads portable_config\script-opts\updater.conf directly so proxy toggles apply immediately)
    if file_exists(gui_exe) then
        mp.command_native_async({
            name = "subprocess",
            playback_only = false,
            capture_stdout = true,
            capture_stderr = true,
            args = {
                gui_exe,
                "--check",
                "--install-dir", mpv_dir,
                "--repo", REPO,
            },
        }, function(success, res)
            if not success or not res or not res.stdout or res.stdout == "" then
                msg.verbose("Silent update check failed via helper")
                return
            end
            local kind, payload = res.stdout:match("^([A-Z]+)\t([^\r\n]*)")
            if kind == "OK" then
                handle_latest_tag(trim(payload))
            elseif kind == "RATELIMIT" then
                msg.warn("Update check rate limited (HTTP " .. tostring(payload) .. ")")
            else
                msg.verbose("Silent update check failed: " .. tostring(payload or res.stdout))
            end
        end)
        return
    end

    -- Fallback: reg query + curl.exe redirect check
    resolve_proxy(function(proxy_addr)
        local args = {
            "curl.exe",
            "-sS",
            "--max-time", "12",
            "-o", "NUL",
            "-w", "%{http_code}\n%{redirect_url}",
            "-H", "User-Agent: mpv-zh-CN-updater",
        }
        if o.use_proxy and proxy_addr and proxy_addr ~= "" then
            table.insert(args, "-x")
            table.insert(args, proxy_addr)
        else
            table.insert(args, "--noproxy")
            table.insert(args, "*")
        end
        table.insert(args, LATEST_WEB_URL)

        mp.command_native_async({
            name = "subprocess",
            playback_only = false,
            capture_stdout = true,
            capture_stderr = true,
            args = args,
        }, function(success, res)
            if not success or not res or res.status ~= 0 or not res.stdout or res.stdout == "" then
                msg.verbose("Silent update check failed: " .. tostring(res and res.stderr or "unknown"))
                return
            end
            local http_code, redirect_url = res.stdout:match("^(%d+)\r?\n([^\r\n]*)")
            if http_code == "403" or http_code == "429" then
                msg.warn("Update check rate limited (HTTP " .. tostring(http_code) .. ")")
                return
            end
            local latest_tag = redirect_url and redirect_url:match("/releases/tag/([^/?#]+)")
            handle_latest_tag(latest_tag)
        end)
    end)
end

local function open_updater_gui()
    local mpv_dir = get_mpv_dir()
    local pid = mp.get_property_number("pid", 0)
    local gui_exe = mpv_dir .. "\\mpv-updater-gui.exe"

    -- Fast path: instant native Win32 GUI (no PowerShell/csc.exe/WPF overhead)
    if file_exists(gui_exe) then
        local args = {
            gui_exe,
            "--install-dir", mpv_dir,
            "--repo", REPO,
            "--mpv-pid", tostring(pid),
        }
        local wid = mp.get_property_number("window-id")
        if wid and wid > 0 then
            table.insert(args, "--owner-hwnd")
            table.insert(args, string.format("%.0f", wid))
        end
        mp.command_native_async({
            name = "subprocess",
            playback_only = false,
            detach = true,
            args = args,
        }, function() end)
        return
    end

    -- Fallback: PowerShell GUI script
    local script_path = mpv_dir .. "\\mpv-updater.ps1"
    if not file_exists(script_path) then
        mp.osd_message("未找到更新脚本 mpv-updater.ps1，请从 Releases 手动下载", 4)
        return
    end

    mp.command_native_async({
        name = "subprocess",
        playback_only = false,
        detach = true,
        args = {
            "powershell.exe",
            "-NoProfile",
            "-STA",
            "-WindowStyle", "Hidden",
            "-ExecutionPolicy", "Bypass",
            "-File", script_path,
            "-InstallDir", mpv_dir,
            "-Repo", REPO,
            "-MpvPid", tostring(pid),
            "-Gui",
        },
    }, function() end)
end

options.read_options(o, "updater")

mp.register_script_message("updater/open-gui", open_updater_gui)
-- Keep legacy message alias in case user has custom key bindings
mp.register_script_message("updater/check", open_updater_gui)

if should_auto_check() then
    mp.add_timeout(3, silent_auto_check)
end
