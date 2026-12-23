--[[
ModernZ 布局与图标主题持久化脚本
- 启动时读取 portable_config/script-opts/modernz.conf 中的 layout / icon_theme，
  同步到 user-data/modernz/layout 与 user-data/modernz/icon-theme 供右键菜单打勾显示
- 通过右键菜单切换布局或图标主题时，既立即生效又持久化写回 modernz.conf，
  打开其他视频或重启 mpv 后依然记住设置
]]

local mp = require "mp"

local function trim(s)
    return ((s or ""):gsub("^%s+", ""):gsub("%s+$", ""))
end

local function get_modernz_conf_path()
    return mp.command_native({"expand-path", "~~/script-opts/modernz.conf"})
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

local function read_conf_value(content, key)
    if not content then
        return nil
    end
    for line in content:gmatch("[^\r\n]+") do
        local stripped = trim(line)
        if stripped ~= "" and stripped:sub(1, 1) ~= "#" then
            local k, v = stripped:match("^([^=%s]+)%s*=%s*(.*)$")
            if k == key then
                return trim(v)
            end
        end
    end
    return nil
end

local function persist_conf_value(key, value)
    local path = get_modernz_conf_path()
    local content = read_file(path) or ""
    local lines = {}
    local found = false

    for line in (content .. "\n"):gmatch("(.-)\r?\n") do
        lines[#lines + 1] = line
    end
    -- Remove trailing extra empty element introduced by appended "\n"
    if #lines > 0 and lines[#lines] == "" then
        table.remove(lines)
    end

    for i, line in ipairs(lines) do
        local stripped = trim(line)
        if stripped ~= "" and stripped:sub(1, 1) ~= "#" then
            local k = stripped:match("^([^=%s]+)%s*=")
            if k == key then
                lines[i] = key .. "=" .. value
                found = true
                break
            end
        end
    end

    if not found then
        lines[#lines + 1] = key .. "=" .. value
    end

    write_file(path, table.concat(lines, "\n") .. "\n")
end

local function sync_initial_state()
    local content = read_file(get_modernz_conf_path())
    local layout = read_conf_value(content, "layout") or "default"
    local icon_theme = read_conf_value(content, "icon_theme") or "fluent"
    mp.set_property_native("user-data/modernz/layout", layout)
    mp.set_property_native("user-data/modernz/icon-theme", icon_theme)
end

local layout_names = {
    default = "默认",
    compact = "紧凑 (Compact)",
    mini = "迷你 (Mini)",
    seekbar = "仅进度条 (Seekbar)",
}

mp.register_script_message("modernz-ui/set-layout", function(layout)
    layout = trim(layout)
    if layout == "" then
        return
    end
    mp.commandv("no-osd", "change-list", "script-opts", "append", "modernz-layout=" .. layout)
    mp.set_property_native("user-data/modernz/layout", layout)
    persist_conf_value("layout", layout)
    mp.osd_message("控制条布局已切换并保存：" .. (layout_names[layout] or layout), 2)
end)

mp.register_script_message("modernz-ui/set-icon-theme", function(theme)
    theme = trim(theme)
    if theme == "" then
        return
    end
    mp.commandv("no-osd", "change-list", "script-opts", "append", "modernz-icon_theme=" .. theme)
    mp.set_property_native("user-data/modernz/icon-theme", theme)
    persist_conf_value("icon_theme", theme)
    mp.osd_message("控制条图标主题已切换并保存：" .. theme, 2)
end)

sync_initial_state()
