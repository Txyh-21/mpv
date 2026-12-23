--[[
mpv 简体中文汉化版 自动更新检查脚本 (Txyh-21/mpv)
- 启动后异步检查 GitHub Releases 最新版本，默认每 24 小时最多检查一次
- 支持通过右键菜单「工具 → 更新 → 启用更新代理」一键开关代理并自动保存配置
- 点击「立即更新」后拉起同目录 mpv-updater.ps1 执行安全替换与重启，保留用户个人配置
]]

local mp = require "mp"
local msg = require "mp.msg"
local utils = require "mp.utils"
local options = require "mp.options"

local REPO = "Txyh-21/mpv"
local API_URL = "https://api.github.com/repos/" .. REPO .. "/releases/latest"

local o = {
    auto_check = true,
    check_interval_hours = 24,
    use_proxy = false,
    proxy_url = "",
}

local checking = false
local latest_info = nil

local function get_mpv_dir()
    local exec_path = mp.command_native({"expand-path", "~~exe_dir/"})
    if exec_path and exec_path ~= "" then
        return (exec_path:gsub("[/\\]+$", ""))
    end
    local cfg = mp.command_native({"expand-path", "~~/"})
    if cfg and cfg ~= "" then
        local dir = cfg:gsub("[/\\]+$", ""):gsub("[/\\]portable_config$", "")
        return dir
    end
    return "."
end

local function get_config_path()
    return mp.command_native({"expand-path", "~~/script-opts/updater.conf"})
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

local function trim(s)
    return ((s or ""):gsub("^%s+", ""):gsub("%s+$", ""))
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

local function sync_menu_state()
    mp.set_property_native("user-data/updater/use-proxy", o.use_proxy and true or false)
end

local function persist_use_proxy(enabled)
    local path = get_config_path()
    local val_str = enabled and "yes" or "no"
    local content = read_file(path)
    if content then
        local replaced, count = content:gsub("(\r?\n?%s*use_proxy%s*=)[^\r\n]*", "%1" .. val_str, 1)
        if count == 0 then
            if content:sub(-1) ~= "\n" then
                content = content .. "\n"
            end
            replaced = content .. "use_proxy=" .. val_str .. "\n"
        end
        write_file(path, replaced)
    else
        local default_conf = table.concat({
            "# mpv 简体中文汉化版 自动更新配置",
            "auto_check=" .. (o.auto_check and "yes" or "no"),
            "check_interval_hours=" .. tostring(o.check_interval_hours),
            "use_proxy=" .. val_str,
            "proxy_url=" .. (o.proxy_url or ""),
            "",
        }, "\n")
        write_file(path, default_conf)
    end
end

local function detect_windows_system_proxy(callback)
    local args = {
        "reg", "query",
        "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings",
    }
    mp.command_native_async({
        name = "subprocess",
        playback_only = false,
        capture_stdout = true,
        capture_stderr = true,
        args = args,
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
        local server = res.stdout:match("ProxyServer%s+REG_SZ%s+([^\r\n]+)")
        server = trim(server)
        if server == "" then
            callback(nil)
            return
        end
        -- Handle protocol-specific format like "http=127.0.0.1:7890;https=127.0.0.1:7890"
        local https_p = server:match("https=([^;]+)")
        local http_p = server:match("http=([^;]+)")
        local chosen = https_p or http_p or server
        chosen = trim(chosen)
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

local function record_check_time()
    write_file(get_cache_path(), tostring(os.time()))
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

local function parse_release_json(raw)
    local data = utils.parse_json(raw)
    if type(data) ~= "table" or not data.tag_name then
        return nil
    end
    local zip_url, sha_url = nil, nil
    if type(data.assets) == "table" then
        for _, asset in ipairs(data.assets) do
            if type(asset) == "table" and type(asset.name) == "string" and type(asset.browser_download_url) == "string" then
                if asset.name:match("%.zip$") then
                    zip_url = asset.browser_download_url
                elseif asset.name == "SHA256SUMS.txt" then
                    sha_url = asset.browser_download_url
                end
            end
        end
    end
    return {
        tag = tostring(data.tag_name),
        name = tostring(data.name or data.tag_name),
        zip_url = zip_url,
        sha_url = sha_url,
    }
end

local function check_update(manual)
    if checking then
        if manual then
            mp.osd_message("正在检查更新，请稍候...", 2)
        end
        return
    end
    checking = true
    if manual then
        local proxy_hint = o.use_proxy and "（已启用代理）" or "（直连）"
        mp.osd_message("正在检查更新" .. proxy_hint .. "...", 3)
    end

    resolve_proxy(function(proxy_addr)
        local args = {
            "curl.exe",
            "-fsSL",
            "--max-time", "12",
            "-H", "Accept: application/vnd.github+json",
            "-H", "User-Agent: mpv-zh-CN-updater",
        }
        if o.use_proxy and proxy_addr and proxy_addr ~= "" then
            table.insert(args, "-x")
            table.insert(args, proxy_addr)
        else
            table.insert(args, "--noproxy")
            table.insert(args, "*")
        end
        table.insert(args, API_URL)

        mp.command_native_async({
            name = "subprocess",
            playback_only = false,
            capture_stdout = true,
            capture_stderr = true,
            args = args,
        }, function(success, res)
            checking = false
            if not success or not res or res.status ~= 0 or not res.stdout or res.stdout == "" then
                msg.verbose("Update check failed: " .. tostring(res and res.stderr or "unknown"))
                if manual then
                    if o.use_proxy then
                        mp.osd_message("检查更新失败：请确认代理是否正常运行，或取消勾选「启用更新代理」", 4)
                    else
                        mp.osd_message("检查更新失败：无法连接 GitHub，可尝试在右键「工具 → 更新」中启用更新代理", 4)
                    end
                end
                return
            end

            local info = parse_release_json(res.stdout)
            if not info then
                if manual then
                    mp.osd_message("检查更新失败：无法解析版本信息", 3)
                end
                return
            end

            record_check_time()
            latest_info = info
            local local_ver = get_local_version()

            if local_ver and local_ver == info.tag then
                if manual then
                    mp.osd_message("当前已是最新版本 (" .. local_ver .. ")", 3)
                end
            else
                local cur_text = local_ver and ("当前: " .. local_ver .. " -> ") or ""
                mp.osd_message("发现新版本: " .. cur_text .. info.tag .. "\n可在右键「工具 → 更新 → 立即更新」中升级", 6)
            end
        end)
    end)
end

local function launch_updater()
    local mpv_dir = get_mpv_dir()
    local script_path = mpv_dir .. "\\mpv-updater.ps1"
    local f = io.open(script_path, "r")
    if not f then
        mp.osd_message("未找到更新脚本 mpv-updater.ps1，请从 Releases 手动下载", 4)
        return
    end
    f:close()

    local pid = mp.get_property_number("pid", 0)
    local use_proxy_arg = o.use_proxy and "1" or "0"
    local proxy_url_arg = trim(o.proxy_url)

    local ps_args = {
        "cmd.exe", "/c", "start", "mpv 自动更新",
        "powershell.exe",
        "-NoProfile",
        "-ExecutionPolicy", "Bypass",
        "-File", script_path,
        "-InstallDir", mpv_dir,
        "-Repo", REPO,
        "-MpvPid", tostring(pid),
        "-UseProxy", use_proxy_arg,
    }
    if proxy_url_arg ~= "" then
        table.insert(ps_args, "-ProxyUrl")
        table.insert(ps_args, proxy_url_arg)
    end

    mp.osd_message("正在启动更新程序，mpv 将自动退出并完成更新...", 3)
    mp.command_native({
        name = "subprocess",
        playback_only = false,
        detach = true,
        args = ps_args,
    })

    mp.add_timeout(0.6, function()
        mp.command("quit")
    end)
end

local function toggle_proxy()
    o.use_proxy = not o.use_proxy
    sync_menu_state()
    persist_use_proxy(o.use_proxy)
    if o.use_proxy then
        local custom = trim(o.proxy_url)
        if custom ~= "" then
            mp.osd_message("更新代理已启用（自定义: " .. custom .. "）", 3)
        else
            mp.osd_message("更新代理已启用（自动跟随 Windows 系统代理）", 3)
        end
    else
        mp.osd_message("更新代理已关闭（直连 GitHub）", 3)
    end
end

local function edit_config()
    local path = get_config_path()
    if not read_file(path) then
        persist_use_proxy(o.use_proxy)
    end
    mp.command_native_async({
        name = "subprocess",
        playback_only = false,
        detach = true,
        args = { "notepad.exe", path },
    }, function() end)
end

options.read_options(o, "updater", function()
    sync_menu_state()
end)
sync_menu_state()

mp.register_script_message("updater/check", function() check_update(true) end)
mp.register_script_message("updater/update", launch_updater)
mp.register_script_message("updater/toggle-proxy", toggle_proxy)
mp.register_script_message("updater/edit-config", edit_config)

if should_auto_check() then
    mp.add_timeout(3, function()
        check_update(false)
    end)
end
