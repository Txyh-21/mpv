--[[
公共工具模块 (zh_common.lua)
供 portable_config/scripts/*.lua 通过 script-modules 复用：
字符串裁剪、URL/路径规范化、文件与 JSON 读写、可执行目录定位、所有者窗口句柄附加及位图字幕表。
]]

local mp = require "mp"
local utils = require "mp.utils"

local M = {}

M.BITMAP_CODECS = {
    hdmv_pgs_subtitle = true,
    dvd_subtitle = true,
    dvb_subtitle = true,
    xsub = true,
    pgssub = true,
    vobsub = true,
}

function M.trim(s)
    return ((s or ""):gsub("^%s+", ""):gsub("%s+$", ""))
end

function M.is_url(path)
    return type(path) == "string" and path:match("^[a-zA-Z][a-zA-Z0-9+%-%.]*://") ~= nil
end

function M.norm_path(path)
    return (path or ""):gsub("/", "\\"):lower()
end

function M.file_exists(path)
    if not path or path == "" then
        return false
    end
    local f = io.open(path, "rb")
    if f then
        f:close()
        return true
    end
    return false
end

function M.read_file(path, mode)
    if not path or path == "" then
        return nil
    end
    local f = io.open(path, mode or "rb")
    if not f then
        return nil
    end
    local content = f:read("*a")
    f:close()
    return content
end

function M.write_file(path, content, mode)
    if not path or path == "" then
        return false
    end
    local f = io.open(path, mode or "wb")
    if not f then
        return false
    end
    f:write(content)
    f:close()
    return true
end

function M.read_json(path)
    local raw = M.read_file(path, "rb")
    if not raw or raw == "" then
        return nil
    end
    local parsed = utils.parse_json(raw)
    return type(parsed) == "table" and parsed or nil
end

function M.write_json(path, tbl)
    local encoded = utils.format_json(tbl)
    if not encoded then
        return false
    end
    return M.write_file(path, encoded, "wb")
end

local function clean_dir(dir)
    dir = (dir:gsub("[/\\]+$", ""))
    if dir:match("^[A-Za-z]:$") then
        return dir .. "\\"
    end
    return dir
end

function M.get_exe_dir()
    local dir = mp.command_native({"expand-path", "~~exe_dir/"})
    if dir and dir ~= "" then
        return clean_dir(dir)
    end
    local cfg = mp.command_native({"expand-path", "~~/"})
    if cfg and cfg ~= "" then
        return clean_dir((cfg:gsub("[/\\]+$", ""):gsub("[/\\]portable_config$", "")))
    end
    return "."
end

function M.append_owner_hwnd(args)
    local wid = mp.get_property_number("window-id")
    if wid and wid > 0 then
        args[#args + 1] = "--owner-hwnd"
        args[#args + 1] = string.format("%.0f", wid)
    end
    return args
end

return M
