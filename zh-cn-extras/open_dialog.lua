--[[
Windows 原生高清「打开文件 / 打开文件夹」对话框脚本 (open_dialog.lua)
- 通过右键「打开 → 文件... / 文件夹...」调用 Windows 原生高 DPI 对话框
- 打开文件支持多选，自动加入播放列表并播放；打开文件夹直接将该文件夹载入播放列表
]]

local mp = require "mp"
local msg = require "mp.msg"

local function trim(s)
    return ((s or ""):gsub("^%s+", ""):gsub("%s+$", ""))
end

local DPI_AWARE_PREAMBLE = [[
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class DpiHelper {
    [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr dpiContext);
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    public static void Enable() {
        try { if (SetProcessDpiAwarenessContext(new IntPtr(-4))) return; } catch {}
        try { SetProcessDPIAware(); } catch {}
    }
}
"@
[DpiHelper]::Enable()
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
]]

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
            return dir
        end
    end
    return ""
end

local function ps_single_quote(s)
    return "'" .. (s or ""):gsub("'", "''") .. "'"
end

local function open_files_dialog()
    local init_dir = get_initial_dir()
    local ps_script = DPI_AWARE_PREAMBLE .. [[
Add-Type -AssemblyName System.Windows.Forms
$dlg = New-Object System.Windows.Forms.OpenFileDialog
$dlg.Title = "选择要播放的视频或音频文件"
$dlg.Multiselect = $true
$dlg.Filter = "媒体文件|*.mp4;*.mkv;*.avi;*.mov;*.wmv;*.flv;*.webm;*.m4v;*.ts;*.m2ts;*.rmvb;*.mpg;*.mpeg;*.vob;*.3gp;*.mp3;*.flac;*.wav;*.aac;*.m4a;*.ogg;*.opus;*.wma|所有文件 (*.*)|*.*"
$initDir = ]] .. ps_single_quote(init_dir) .. [[
if ($initDir -and (Test-Path -LiteralPath $initDir)) { $dlg.InitialDirectory = $initDir }
$owner = New-Object System.Windows.Forms.Form
$owner.TopMost = $true
$owner.StartPosition = "Manual"
$owner.Location = New-Object System.Drawing.Point(-32000, -32000)
$owner.Size = New-Object System.Drawing.Size(1, 1)
if ($dlg.ShowDialog($owner) -eq [System.Windows.Forms.DialogResult]::OK) {
    foreach ($f in $dlg.FileNames) { [Console]::WriteLine($f) }
}
$owner.Dispose()
]]

    mp.command_native_async({
        name = "subprocess",
        playback_only = false,
        capture_stdout = true,
        capture_stderr = true,
        args = {
            "powershell.exe",
            "-NoProfile",
            "-STA",
            "-WindowStyle", "Hidden",
            "-Command", ps_script,
        },
    }, function(success, res)
        if not success or not res or res.status ~= 0 or not res.stdout then
            msg.verbose("Open file dialog canceled or failed")
            return
        end
        local files = {}
        for line in res.stdout:gmatch("[^\r\n]+") do
            local p = trim(line)
            if p ~= "" then
                files[#files + 1] = p
            end
        end
        if #files == 0 then
            return
        end
        mp.commandv("loadfile", files[1], "replace")
        for i = 2, #files do
            mp.commandv("loadfile", files[i], "append")
        end
    end)
end

local function open_folder_dialog()
    local init_dir = get_initial_dir()
    local ps_script = DPI_AWARE_PREAMBLE .. [[
Add-Type -AssemblyName System.Windows.Forms
$dlg = New-Object System.Windows.Forms.OpenFileDialog
$dlg.Title = "选择要播放的文件夹"
$dlg.ValidateNames = $false
$dlg.CheckFileExists = $false
$dlg.CheckPathExists = $true
$dlg.FileName = "选择此文件夹"
$initDir = ]] .. ps_single_quote(init_dir) .. [[
if ($initDir -and (Test-Path -LiteralPath $initDir)) { $dlg.InitialDirectory = $initDir }
$owner = New-Object System.Windows.Forms.Form
$owner.TopMost = $true
$owner.StartPosition = "Manual"
$owner.Location = New-Object System.Drawing.Point(-32000, -32000)
$owner.Size = New-Object System.Drawing.Size(1, 1)
if ($dlg.ShowDialog($owner) -eq [System.Windows.Forms.DialogResult]::OK) {
    $folder = [System.IO.Path]::GetDirectoryName($dlg.FileName)
    if ($folder) { [Console]::WriteLine($folder) }
}
$owner.Dispose()
]]

    mp.command_native_async({
        name = "subprocess",
        playback_only = false,
        capture_stdout = true,
        capture_stderr = true,
        args = {
            "powershell.exe",
            "-NoProfile",
            "-STA",
            "-WindowStyle", "Hidden",
            "-Command", ps_script,
        },
    }, function(success, res)
        if not success or not res or res.status ~= 0 or not res.stdout then
            msg.verbose("Open folder dialog canceled or failed")
            return
        end
        local folder = trim(res.stdout:match("[^\r\n]+"))
        if folder ~= "" then
            mp.commandv("loadfile", folder, "replace")
        end
    end)
end

mp.register_script_message("open-dialog/files", open_files_dialog)
mp.register_script_message("open-dialog/folder", open_folder_dialog)
