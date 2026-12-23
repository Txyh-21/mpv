param(
    [Parameter(Mandatory = $true)]
    [string]$InstallDir,
    [string]$Repo = "Txyh-21/mpv",
    [int]$MpvPid = 0,
    [string]$UseProxy = "0",
    [string]$ProxyUrl = ""
)

$ErrorActionPreference = "Stop"
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

Write-Host "==============================================" -ForegroundColor Cyan
Write-Host "   mpv 简体中文汉化版 自动更新程序" -ForegroundColor Cyan
Write-Host "==============================================" -ForegroundColor Cyan
Write-Host ""

$enableProxy = ($UseProxy -eq "1" -or $UseProxy -eq "true" -or $UseProxy -eq "yes")

function Get-CurlProxyArgs {
    if (-not $enableProxy) {
        return @("--noproxy", "*")
    }
    if (-not [string]::IsNullOrWhiteSpace($ProxyUrl)) {
        return @("-x", $ProxyUrl.Trim())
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

$curlProxyArgs = Get-CurlProxyArgs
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
    # 1. 等待旧 mpv 进程退出
    if ($MpvPid -gt 0) {
        Write-Host "[1/5] 等待 mpv (PID: $MpvPid) 退出..."
        $waited = 0
        while ($waited -lt 15) {
            $proc = Get-Process -Id $MpvPid -ErrorAction SilentlyContinue
            if (-not $proc) { break }
            Start-Sleep -Milliseconds 500
            $waited += 0.5
        }
    }

    # 2. 获取最新 Release 信息
    Write-Host "[2/5] 正在获取最新版本信息 ($Repo)..."
    $apiUrl = "https://api.github.com/repos/$Repo/releases/latest"
    $jsonText = & curl.exe -fsSL --max-time 20 @curlProxyArgs -H "Accept: application/vnd.github+json" -H "User-Agent: mpv-zh-CN-updater" $apiUrl
    if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace($jsonText)) {
        throw "获取最新版本信息失败，请检查网络或代理设置。"
    }

    $release = $jsonText | ConvertFrom-Json
    $latestTag = $release.tag_name
    $localVerFile = Join-Path $InstallDir "version.txt"
    $localTag = if (Test-Path $localVerFile) { (Get-Content -Raw -Encoding UTF8 $localVerFile).Trim() } else { "未知" }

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

    # 4. 解压并安全替换（保留用户个人配置文件）
    Write-Host "[4/5] 正在解压并更新程序文件（保留个人配置）..."
    Expand-Archive -Path $zipPath -DestinationPath $extractDir -Force

    # 保护用户自定义配置：仅当目标文件不存在时才复制，已存在则保留用户设置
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
