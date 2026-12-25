--[[
Windows 原生高清「打开文件 / 打开文件夹」对话框脚本 (open_dialog.lua)
- 优先调用同目录下的原生轻量 Win32 助手 mpv-open-dialog.exe（毫秒级弹出、Per-Monitor V2 高 DPI、零黑框）
- 若 mpv-open-dialog.exe 不存在，则回退到无 Add-Type 编译开销的精简 PowerShell + WinForms 对话框
- 打开文件支持多选，自动加入播放列表并播放；打开文件夹直接将该文件夹载入播放列表
]]

local mp = require "mp"
local msg = require "mp.msg"
local utils = require "mp.utils"

local function trim(s)
    return ((s or ""):gsub("^%s+", ""):gsub("%s+$", ""))
end

local B64_CHARS = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"

local function base64_encode(bytes)
    local out = {}
    local len = #bytes
    local i = 1
    while i <= len do
        local b1 = bytes:byte(i) or 0
        local b2 = bytes:byte(i + 1) or 0
        local b3 = bytes:byte(i + 2) or 0
        local n = b1 * 65536 + b2 * 256 + b3
        local c1 = math.floor(n / 262144) % 64 + 1
        local c2 = math.floor(n / 4096) % 64 + 1
        local c3 = math.floor(n / 64) % 64 + 1
        local c4 = n % 64 + 1
        out[#out + 1] = B64_CHARS:sub(c1, c1)
        out[#out + 1] = B64_CHARS:sub(c2, c2)
        out[#out + 1] = (i + 1 <= len) and B64_CHARS:sub(c3, c3) or "="
        out[#out + 1] = (i + 2 <= len) and B64_CHARS:sub(c4, c4) or "="
        i = i + 3
    end
    return table.concat(out)
end

local function utf8_to_utf16le(s)
    local out = {}
    local i = 1
    local len = #s
    while i <= len do
        local b1 = s:byte(i)
        local cp
        if b1 < 0x80 then
            cp = b1
            i = i + 1
        elseif b1 < 0xE0 and i + 1 <= len then
            local b2 = s:byte(i + 1)
            cp = (b1 - 0xC0) * 64 + (b2 - 0x80)
            i = i + 2
        elseif b1 < 0xF0 and i + 2 <= len then
            local b2, b3 = s:byte(i + 1, i + 2)
            cp = (b1 - 0xE0) * 4096 + (b2 - 0x80) * 64 + (b3 - 0x80)
            i = i + 3
        elseif i + 3 <= len then
            local b2, b3, b4 = s:byte(i + 1, i + 3)
            cp = (b1 - 0xF0) * 262144 + (b2 - 0x80) * 4096 + (b3 - 0x80) * 64 + (b4 - 0x80)
            i = i + 4
        else
            cp = 0x3F
            i = i + 1
        end

        if cp <= 0xFFFF then
            out[#out + 1] = string.char(cp % 256, math.floor(cp / 256))
        else
            local v = cp - 0x10000
            local hi = 0xD800 + math.floor(v / 1024)
            local lo = 0xDC00 + (v % 1024)
            out[#out + 1] = string.char(hi % 256, math.floor(hi / 256), lo % 256, math.floor(lo / 256))
        end
    end
    return table.concat(out)
end

local function encode_ps_command(script)
    return base64_encode(utf8_to_utf16le(script))
end

local function ps_single_quote(s)
    return "'" .. (s or ""):gsub("'", "''") .. "'"
end

local function get_initial_dir()
    local path = mp.get_property("path")
    if path and path ~= "" and not path:match("^[a-zA-Z][a-zA-Z0-9+.-]*://") then
        local wd = mp.get_property("working-directory") or ""
        local full = path
        if not path:match("^[a-zA-Z]:") and not path:match("^\\\\") and wd ~= "" then
            full = wd:gsub("[/\\]+$", "") .. "\\" .. path
        end
        local dir = full:gsub("/", "\\"):match("^(.*)\\[^\\]+$")
        if dir and dir ~= "" then
            if dir:match("^[a-zA-Z]:$") then
                dir = dir .. "\\"
            end
            return dir
        end
    end
    return ""
end

local function find_helper_exe()
    local exe_dir = mp.command_native({"expand-path", "~~exe_dir/"})
    if exe_dir and exe_dir ~= "" then
        local candidate = utils.join_path(exe_dir, "mpv-open-dialog.exe")
        local info = utils.file_info(candidate)
        if info and info.is_file then
            return candidate
        end
    end
    return nil
end

local function run_dialog_subprocess(args, on_lines)
    mp.command_native_async({
        name = "subprocess",
        playback_only = false,
        capture_stdout = true,
        capture_stderr = true,
        args = args,
    }, function(success, res)
        if not success or not res then
            msg.warn("无法启动文件选择对话框")
            mp.osd_message("打开文件对话框失败", 3)
            return
        end
        if res.status ~= 0 then
            msg.warn("文件选择对话框异常退出: " .. tostring(res.stderr or res.status))
            mp.osd_message("打开文件对话框失败", 3)
            return
        end
        if not res.stdout or res.stdout == "" then
            return
        end
        local lines = {}
        for line in res.stdout:gmatch("[^\r\n]+") do
            local p = trim(line)
            if p ~= "" then
                lines[#lines + 1] = p
            end
        end
        if #lines > 0 then
            on_lines(lines)
        end
    end)
end

-- 回退路径：不调用 Add-Type -TypeDefinition（避免触发 csc.exe 编译）且不加载 System.Drawing
local PS_PREAMBLE = table.concat({
    '$ErrorActionPreference = "Stop"',
    '[Console]::OutputEncoding = [System.Text.Encoding]::UTF8',
    'Add-Type -AssemblyName System.Windows.Forms',
    '[System.Windows.Forms.Application]::EnableVisualStyles()',
}, "\r\n")

local function run_ps_dialog(ps_script, on_lines)
    local encoded = encode_ps_command(ps_script)
    run_dialog_subprocess({
        "powershell.exe",
        "-NoProfile",
        "-STA",
        "-WindowStyle", "Hidden",
        "-EncodedCommand", encoded,
    }, on_lines)
end

local function open_native_dialog(helper, mode, init_dir, on_lines)
    local args = { helper, mode }
    if init_dir ~= "" then
        args[#args + 1] = init_dir
    end
    local wid = mp.get_property_number("window-id")
    if wid and wid > 0 then
        args[#args + 1] = "--owner-hwnd"
        args[#args + 1] = string.format("%.0f", wid)
    end
    run_dialog_subprocess(args, on_lines)
end

local function on_files_selected(files)
    mp.commandv("loadfile", files[1], "replace")
    for i = 2, #files do
        mp.commandv("loadfile", files[i], "append")
    end
end

local function on_folder_selected(lines)
    mp.commandv("loadfile", lines[1], "replace")
end

local function open_files_dialog()
    local init_dir = get_initial_dir()
    local helper = find_helper_exe()
    if helper then
        open_native_dialog(helper, "files", init_dir, on_files_selected)
        return
    end

    local ps_script = table.concat({
        PS_PREAMBLE,
        '$dlg = New-Object System.Windows.Forms.OpenFileDialog',
        '$dlg.Title = "选择要播放的视频或音频文件"',
        '$dlg.Multiselect = $true',
        '$dlg.Filter = "媒体文件|*.mp4;*.mkv;*.avi;*.mov;*.wmv;*.flv;*.webm;*.m4v;*.ts;*.m2ts;*.rmvb;*.mpg;*.mpeg;*.vob;*.3gp;*.mp3;*.flac;*.wav;*.aac;*.m4a;*.ogg;*.opus;*.wma|所有文件 (*.*)|*.*"',
        '$initDir = ' .. ps_single_quote(init_dir),
        'if ($initDir -and (Test-Path -LiteralPath $initDir)) { $dlg.InitialDirectory = $initDir }',
        '$owner = New-Object System.Windows.Forms.Form',
        '$owner.TopMost = $true',
        '$owner.StartPosition = "Manual"',
        '$owner.Left = -32000; $owner.Top = -32000; $owner.Width = 1; $owner.Height = 1',
        'try {',
        '    if ($dlg.ShowDialog($owner) -eq [System.Windows.Forms.DialogResult]::OK) {',
        '        foreach ($f in $dlg.FileNames) { [Console]::WriteLine($f) }',
        '    }',
        '} finally {',
        '    $owner.Dispose()',
        '}',
    }, "\r\n")

    run_ps_dialog(ps_script, on_files_selected)
end

local function open_folder_dialog()
    local init_dir = get_initial_dir()
    local helper = find_helper_exe()
    if helper then
        open_native_dialog(helper, "folder", init_dir, on_folder_selected)
        return
    end

    local ps_script = table.concat({
        PS_PREAMBLE,
        '$dlg = New-Object System.Windows.Forms.OpenFileDialog',
        '$dlg.Title = "选择要播放的文件夹"',
        '$dlg.ValidateNames = $false',
        '$dlg.CheckFileExists = $false',
        '$dlg.CheckPathExists = $true',
        '$dlg.FileName = "选择此文件夹"',
        '$initDir = ' .. ps_single_quote(init_dir),
        'if ($initDir -and (Test-Path -LiteralPath $initDir)) { $dlg.InitialDirectory = $initDir }',
        '$owner = New-Object System.Windows.Forms.Form',
        '$owner.TopMost = $true',
        '$owner.StartPosition = "Manual"',
        '$owner.Left = -32000; $owner.Top = -32000; $owner.Width = 1; $owner.Height = 1',
        'try {',
        '    if ($dlg.ShowDialog($owner) -eq [System.Windows.Forms.DialogResult]::OK) {',
        '        $folder = [System.IO.Path]::GetDirectoryName($dlg.FileName)',
        '        if ($folder) { [Console]::WriteLine($folder) }',
        '    }',
        '} finally {',
        '    $owner.Dispose()',
        '}',
    }, "\r\n")

    run_ps_dialog(ps_script, on_folder_selected)
end

mp.register_script_message("open-dialog/files", open_files_dialog)
mp.register_script_message("open-dialog/folder", open_folder_dialog)
