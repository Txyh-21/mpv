param(
    [Parameter(Mandatory = $true)]
    [string]$InstallDir,
    [string]$Repo = "Txyh-21/mpv",
    [int]$MpvPid = 0,
    [string]$UseProxy = "0",
    [string]$ProxyUrl = "",
    [switch]$Gui
)

$ErrorActionPreference = "Stop"
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$ConfigPath = Join-Path $InstallDir "portable_config\script-opts\updater.conf"
$LocalVerFile = Join-Path $InstallDir "version.txt"

function Read-UpdaterConfig {
    $cfg = @{
        auto_check = "yes"
        check_interval_hours = "24"
        use_proxy = "no"
        proxy_url = ""
    }
    if (Test-Path $ConfigPath) {
        foreach ($line in (Get-Content -Path $ConfigPath -Encoding UTF8)) {
            $trimmed = $line.Trim()
            if ($trimmed -eq "" -or $trimmed.StartsWith("#")) { continue }
            if ($trimmed -match "^([^=\s]+)\s*=\s*(.*)$") {
                $cfg[$Matches[1].Trim()] = $Matches[2].Trim()
            }
        }
    }
    return $cfg
}

function Save-UpdaterConfig([hashtable]$cfg) {
    $dir = Split-Path -Path $ConfigPath -Parent
    if (-not (Test-Path $dir)) {
        New-Item -ItemType Directory -Path $dir -Force | Out-Null
    }
    $lines = @(
        "# mpv 简体中文汉化版 自动更新配置",
        "# 可在「右键 → 工具 → 检查更新...」窗口中直接切换代理并自动保存",
        "",
        "auto_check=$($cfg['auto_check'])",
        "check_interval_hours=$($cfg['check_interval_hours'])",
        "use_proxy=$($cfg['use_proxy'])",
        "proxy_url=$($cfg['proxy_url'])"
    )
    [System.IO.File]::WriteAllLines($ConfigPath, $lines, (New-Object System.Text.UTF8Encoding($false)))
}

function Get-LocalVersion {
    if (Test-Path $LocalVerFile) {
        $v = (Get-Content -Raw -Encoding UTF8 $LocalVerFile).Trim()
        if ($v -ne "") { return $v }
    }
    return "未知"
}

function Get-CurlProxyArgs([bool]$enableProxy, [string]$customProxy) {
    if (-not $enableProxy) {
        return @("--noproxy", "*")
    }
    if (-not [string]::IsNullOrWhiteSpace($customProxy)) {
        return @("-x", $customProxy.Trim())
    }
    try {
        $reg = Get-ItemProperty -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Internet Settings" -ErrorAction SilentlyContinue
        if ($reg -and $reg.ProxyEnable -eq 1 -and -not [string]::IsNullOrWhiteSpace($reg.ProxyServer)) {
            $server = $reg.ProxyServer.Trim()
            if ($server -match "https=([^;]+)") {
                $server = $Matches[1]
            } elseif ($server -match "http=([^;]+)") {
                $server = $Matches[1]
            }
            if ($server -notmatch "^[a-zA-Z]+://") {
                $server = "http://$server"
            }
            return @("-x", $server)
        }
    } catch {}
    return @()
}

function Get-LatestRelease([bool]$enableProxy, [string]$customProxy) {
    $curlProxyArgs = Get-CurlProxyArgs $enableProxy $customProxy
    $apiUrl = "https://api.github.com/repos/$Repo/releases/latest"
    $jsonText = & curl.exe -fsSL --max-time 15 @curlProxyArgs -H "Accept: application/vnd.github+json" -H "User-Agent: mpv-zh-CN-updater" $apiUrl
    if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace($jsonText)) {
        throw "无法连接到 GitHub，请检查网络或切换「启用代理」后重试。"
    }
    return ($jsonText | ConvertFrom-Json)
}

function Show-UpdateGui {
    Add-Type -AssemblyName System.Windows.Forms
    Add-Type -AssemblyName System.Drawing
    [System.Windows.Forms.Application]::EnableVisualStyles()

    $cfg = Read-UpdaterConfig
    $localVer = Get-LocalVersion

    $form = New-Object System.Windows.Forms.Form
    $form.Text = "mpv 检查更新"
    $form.Size = New-Object System.Drawing.Size(430, 225)
    $form.StartPosition = "CenterScreen"
    $form.FormBorderStyle = "FixedDialog"
    $form.MaximizeBox = $false
    $form.MinimizeBox = $false
    $form.TopMost = $true
    $form.Font = New-Object System.Drawing.Font("Microsoft YaHei UI", 9)

    $lblVer = New-Object System.Windows.Forms.Label
    $lblVer.Text = "当前版本：$localVer"
    $lblVer.Location = New-Object System.Drawing.Point(20, 18)
    $lblVer.Size = New-Object System.Drawing.Size(380, 22)
    $form.Controls.Add($lblVer)

    $chkProxy = New-Object System.Windows.Forms.CheckBox
    $chkProxy.Text = "启用更新代理（勾选后立即生效并保存，不会关闭此窗口）"
    $chkProxy.Location = New-Object System.Drawing.Point(20, 48)
    $chkProxy.Size = New-Object System.Drawing.Size(385, 24)
    $chkProxy.Checked = ($cfg["use_proxy"] -eq "yes" -or $cfg["use_proxy"] -eq "true" -or $cfg["use_proxy"] -eq "1")
    $form.Controls.Add($chkProxy)

    $lblProxy = New-Object System.Windows.Forms.Label
    $lblProxy.Text = "自定义代理（留空自动跟随系统代理）："
    $lblProxy.Location = New-Object System.Drawing.Point(20, 78)
    $lblProxy.Size = New-Object System.Drawing.Size(380, 20)
    $form.Controls.Add($lblProxy)

    $txtProxy = New-Object System.Windows.Forms.TextBox
    $txtProxy.Text = $cfg["proxy_url"]
    $txtProxy.Location = New-Object System.Drawing.Point(20, 100)
    $txtProxy.Size = New-Object System.Drawing.Size(375, 24)
    $txtProxy.Enabled = $chkProxy.Checked
    $form.Controls.Add($txtProxy)

    $lblStatus = New-Object System.Windows.Forms.Label
    $lblStatus.Text = "就绪。调整代理设置后可直接点击「检查更新」。"
    $lblStatus.ForeColor = [System.Drawing.Color]::DimGray
    $lblStatus.Location = New-Object System.Drawing.Point(20, 130)
    $lblStatus.Size = New-Object System.Drawing.Size(380, 20)
    $form.Controls.Add($lblStatus)

    $btnCheck = New-Object System.Windows.Forms.Button
    $btnCheck.Text = "检查更新"
    $btnCheck.Location = New-Object System.Drawing.Point(210, 156)
    $btnCheck.Size = New-Object System.Drawing.Size(90, 28)
    $form.Controls.Add($btnCheck)

    $btnClose = New-Object System.Windows.Forms.Button
    $btnClose.Text = "关闭"
    $btnClose.Location = New-Object System.Drawing.Point(308, 156)
    $btnClose.Size = New-Object System.Drawing.Size(87, 28)
    $btnClose.Add_Click({ $form.Close() })
    $form.Controls.Add($btnClose)

    $saveCurrentProxy = {
        $cfg["use_proxy"] = if ($chkProxy.Checked) { "yes" } else { "no" }
        $cfg["proxy_url"] = $txtProxy.Text.Trim()
        Save-UpdaterConfig $cfg
    }

    $chkProxy.Add_CheckedChanged({
        $txtProxy.Enabled = $chkProxy.Checked
        & $saveCurrentProxy
        if ($chkProxy.Checked) {
            $lblStatus.Text = "已启用更新代理并保存，可直接点击「检查更新」。"
        } else {
            $lblStatus.Text = "已关闭更新代理（直连模式），可直接点击「检查更新」。"
        }
    })

    $txtProxy.Add_Leave({ & $saveCurrentProxy })

    $btnCheck.Add_Click({
        & $saveCurrentProxy
        $btnCheck.Enabled = $false
        $btnCheck.Text = "检查中..."
        $lblStatus.Text = "正在连接 GitHub 获取最新版本信息..."
        $form.Refresh()

        try {
            $release = Get-LatestRelease $chkProxy.Checked $txtProxy.Text.Trim()
            $latestTag = [string]$release.tag_name
            $localVerNow = Get-LocalVersion

            if ($localVerNow -eq $latestTag) {
                $lblStatus.Text = "当前已是最新版本 ($localVerNow)。"
                [System.Windows.Forms.MessageBox]::Show(
                    $form,
                    "当前已是最新版本 ($localVerNow)，无需更新。",
                    "检查更新",
                    [System.Windows.Forms.MessageBoxButtons]::OK,
                    [System.Windows.Forms.MessageBoxIcon]::Information
                ) | Out-Null
            } else {
                $lblStatus.Text = "发现新版本：$latestTag"
                $msgText = "检测到新版本：$latestTag`n当前版本：$localVerNow`n`n是否立即下载并更新？（将保留你的个人配置）"
                $answer = [System.Windows.Forms.MessageBox]::Show(
                    $form,
                    $msgText,
                    "发现新版本",
                    [System.Windows.Forms.MessageBoxButtons]::YesNo,
                    [System.Windows.Forms.MessageBoxIcon]::Question
                )
                if ($answer -eq [System.Windows.Forms.DialogResult]::Yes) {
                    $useProxyArg = if ($chkProxy.Checked) { "1" } else { "0" }
                    $proxyUrlArg = $txtProxy.Text.Trim()
                    $argList = @(
                        "-NoProfile",
                        "-ExecutionPolicy", "Bypass",
                        "-File", "`"$PSCommandPath`"",
                        "-InstallDir", "`"$InstallDir`"",
                        "-Repo", "`"$Repo`"",
                        "-MpvPid", "$MpvPid",
                        "-UseProxy", "$useProxyArg"
                    )
                    if ($proxyUrlArg -ne "") {
                        $argList += @("-ProxyUrl", "`"$proxyUrlArg`"")
                    }
                    Start-Process -FilePath "powershell.exe" -ArgumentList ($argList -join " ")
                    $form.Close()
                    return
                }
            }
        } catch {
            $lblStatus.Text = "检查失败，请确认网络或代理设置后重试。"
            [System.Windows.Forms.MessageBox]::Show(
                $form,
                "检查更新失败：`n$($_.Exception.Message)",
                "检查更新失败",
                [System.Windows.Forms.MessageBoxButtons]::OK,
                [System.Windows.Forms.MessageBoxIcon]::Warning
            ) | Out-Null
        } finally {
            if (-not $form.IsDisposed) {
                $btnCheck.Enabled = $true
                $btnCheck.Text = "检查更新"
            }
        }
    })

    $form.AcceptButton = $btnCheck
    $form.CancelButton = $btnClose
    [void]$form.ShowDialog()
}

if ($Gui) {
    Show-UpdateGui
    exit 0
}

Write-Host "==============================================" -ForegroundColor Cyan
Write-Host "   mpv 简体中文汉化版 自动更新程序" -ForegroundColor Cyan
Write-Host "==============================================" -ForegroundColor Cyan
Write-Host ""

$enableProxy = ($UseProxy -eq "1" -or $UseProxy -eq "true" -or $UseProxy -eq "yes")
$curlProxyArgs = Get-CurlProxyArgs $enableProxy $ProxyUrl

if ($enableProxy) {
    if ($curlProxyArgs.Count -ge 2 -and $curlProxyArgs[0] -eq "-x") {
        Write-Host "[代理] 已启用代理: $($curlProxyArgs[1])" -ForegroundColor Yellow
    } else {
        Write-Host "[代理] 已启用代理（当前未检测到 Windows 系统代理，将尝试直连）" -ForegroundColor Yellow
    }
} else {
    Write-Host "[网络] 直连模式（未启用代理）" -ForegroundColor Gray
}

try {
    # 1. 关闭并等待旧 mpv 进程退出
    if ($MpvPid -gt 0) {
        Write-Host "[1/5] 正在关闭 mpv (PID: $MpvPid) 以释放文件..."
        $proc = Get-Process -Id $MpvPid -ErrorAction SilentlyContinue
        if ($proc) {
            try { $null = $proc.CloseMainWindow() } catch {}
            $waited = 0
            while ($waited -lt 8) {
                $proc = Get-Process -Id $MpvPid -ErrorAction SilentlyContinue
                if (-not $proc) { break }
                Start-Sleep -Milliseconds 400
                $waited += 0.4
            }
            $proc = Get-Process -Id $MpvPid -ErrorAction SilentlyContinue
            if ($proc) {
                Stop-Process -Id $MpvPid -Force -ErrorAction SilentlyContinue
                Start-Sleep -Milliseconds 500
            }
        }
    }

    # 2. 获取最新 Release 信息
    Write-Host "[2/5] 正在获取最新版本信息 ($Repo)..."
    $release = Get-LatestRelease $enableProxy $ProxyUrl
    $latestTag = [string]$release.tag_name
    $localTag = Get-LocalVersion

    Write-Host "      当前版本: $localTag"
    Write-Host "      最新版本: $latestTag"

    if ($localTag -eq $latestTag) {
        Write-Host ""
        Write-Host "当前已经是最新版本，无需更新！" -ForegroundColor Green
        Start-Sleep -Seconds 2
        exit 0
    }

    $zipAsset = $release.assets | Where-Object { $_.name -like "*.zip" } | Select-Object -First 1
    $shaAsset = $release.assets | Where-Object { $_.name -eq "SHA256SUMS.txt" } | Select-Object -First 1
    if (-not $zipAsset) {
        throw "最新 Release ($latestTag) 中未找到 Windows 压缩包。"
    }

    # 3. 下载压缩包与校验文件
    $tempRoot = Join-Path $env:TEMP ("mpv-update-" + [Guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Path $tempRoot -Force | Out-Null
    $zipPath = Join-Path $tempRoot $zipAsset.name
    $extractDir = Join-Path $tempRoot "extracted"

    Write-Host "[3/5] 正在下载 $($zipAsset.name)..."
    & curl.exe -fL --progress-bar @curlProxyArgs -o $zipPath $zipAsset.browser_download_url
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path $zipPath)) {
        throw "下载更新包失败。"
    }

    if ($shaAsset) {
        Write-Host "      正在校验 SHA-256 完整性..."
        $shaPath = Join-Path $tempRoot "SHA256SUMS.txt"
        & curl.exe -fsSL --max-time 20 @curlProxyArgs -o $shaPath $shaAsset.browser_download_url
        if ($LASTEXITCODE -eq 0 -and (Test-Path $shaPath)) {
            $expectedLine = Get-Content $shaPath | Where-Object { $_ -match [regex]::Escape($zipAsset.name) } | Select-Object -First 1
            if ($expectedLine) {
                $expectedHash = ($expectedLine -split "\s+")[0].Trim().ToUpperInvariant()
                $actualHash = (Get-FileHash -Path $zipPath -Algorithm SHA256).Hash.ToUpperInvariant()
                if ($expectedHash -ne $actualHash) {
                    throw "SHA-256 校验失败！预期: $expectedHash，实际: $actualHash。已中止更新以保护现有文件。"
                }
                Write-Host "      SHA-256 校验通过。" -ForegroundColor Green
            }
        }
    }

    # 4. 解压并安全替换（保留用户个人配置，并清理旧版本多余文件）
    Write-Host "[4/5] 正在解压并更新程序文件（保留个人配置）..."
    Expand-Archive -Path $zipPath -DestinationPath $extractDir -Force

    $preserveRelativePaths = @(
        "portable_config\mpv.conf",
        "portable_config\input.conf",
        "portable_config\script-opts\modernz.conf",
        "portable_config\script-opts\thumbfast.conf",
        "portable_config\script-opts\updater.conf"
    )

    Get-ChildItem -Path $extractDir -Recurse -File | ForEach-Object {
        $rel = $_.FullName.Substring($extractDir.Length).TrimStart("\", "/")
        $dest = Join-Path $InstallDir $rel
        $destDir = Split-Path -Path $dest -Parent
        if (-not (Test-Path $destDir)) {
            New-Item -ItemType Directory -Path $destDir -Force | Out-Null
        }

        $isPreserved = $preserveRelativePaths -contains $rel
        if ($isPreserved -and (Test-Path $dest)) {
            Write-Host "      [保留配置] $rel" -ForegroundColor DarkGray
        } else {
            Copy-Item -Path $_.FullName -Destination $dest -Force
        }
    }

    # 清理旧版本遗留的不必要文件（如 LICENSE、md 文档等）
    $obsoleteFiles = @(
        "LICENSE",
        "LICENSE.GPL",
        "LICENSE.LGPL",
        "COPYING",
        "Copyright",
        "README.md",
        "build-details.md"
    )
    foreach ($obsolete in $obsoleteFiles) {
        $obsoletePath = Join-Path $InstallDir $obsolete
        if (Test-Path $obsoletePath) {
            Remove-Item -Path $obsoletePath -Force -ErrorAction SilentlyContinue
            Write-Host "      [已清理冗余文件] $obsolete" -ForegroundColor DarkGray
        }
    }

    # 5. 清理并重启 mpv
    Write-Host "[5/5] 清理临时文件..."
    Remove-Item -Path $tempRoot -Recurse -Force -ErrorAction SilentlyContinue

    Write-Host ""
    Write-Host "更新完成！当前版本已升级至 $latestTag" -ForegroundColor Green
    $mpvExe = Join-Path $InstallDir "mpv.exe"
    if (Test-Path $mpvExe) {
        Write-Host "正在重新启动 mpv..."
        Start-Process -FilePath $mpvExe
    }
    Start-Sleep -Seconds 2
} catch {
    Write-Host ""
    Write-Host "更新失败：$($_.Exception.Message)" -ForegroundColor Red
    Write-Host "按任意键关闭窗口..."
    $null = $Host.UI.RawUI.ReadKey("NoEcho,IncludeKeyDown")
    exit 1
}
