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

$LocalVerFile = Join-Path $InstallDir "version.txt"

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

function Get-RemoteFileSize([string]$url, [string[]]$curlProxyArgs) {
    try {
        $out = & curl.exe -sSLI --max-time 10 @curlProxyArgs -H "User-Agent: mpv-zh-CN-updater" $url 2>$null
        if ($LASTEXITCODE -eq 0 -and $out) {
            $cl = ($out | Where-Object { $_ -match '^content-length:\s*(\d+)' } | Select-Object -Last 1)
            if ($cl -and $cl -match '^content-length:\s*(\d+)') {
                return [int64]$Matches[1]
            }
        }
    } catch {}
    return [int64]0
}

function Get-LatestRelease([bool]$enableProxy, [string]$customProxy) {
    $curlProxyArgs = Get-CurlProxyArgs $enableProxy $customProxy

    # 1. 优先通过网页跳转 /releases/latest 读取 Location 中的 tag（完全不消耗 60 次/小时的 GitHub API 限额）
    $webUrl = "https://github.com/$Repo/releases/latest"
    $webOut = & curl.exe -sS --max-time 15 @curlProxyArgs -o NUL -w "%{http_code}`n%{redirect_url}" -H "User-Agent: mpv-zh-CN-updater" $webUrl 2>$null
    if ($LASTEXITCODE -eq 0 -and $webOut) {
        $lines = @($webOut -split "`r?`n")
        $httpCode = if ($lines.Count -ge 1) { $lines[0].Trim() } else { "" }
        $redirectUrl = if ($lines.Count -ge 2) { $lines[1].Trim() } else { "" }

        if ($httpCode -eq "403" -or $httpCode -eq "429") {
            throw "请求频率超限（HTTP $httpCode），请稍后重试或切换代理节点。"
        }

        if ($redirectUrl -match '/releases/tag/([^/?#]+)') {
            $tag = [Uri]::UnescapeDataString($Matches[1])
            $zipName = "mpv-zh-CN-$tag-win64.zip"
            $zipUrl = "https://github.com/$Repo/releases/download/$tag/$zipName"
            $shaUrl = "https://github.com/$Repo/releases/download/$tag/SHA256SUMS.txt"
            $zipSize = Get-RemoteFileSize $zipUrl $curlProxyArgs

            if ($zipSize -gt 0) {
                return [PSCustomObject]@{
                    tag_name = $tag
                    assets = @(
                        [PSCustomObject]@{
                            name = $zipName
                            browser_download_url = $zipUrl
                            size = $zipSize
                        },
                        [PSCustomObject]@{
                            name = "SHA256SUMS.txt"
                            browser_download_url = $shaUrl
                            size = 0
                        }
                    )
                }
            }
            # 若标准直链不存在（如旧版非标准 zip 命名），回退 API 获取资产列表
        }
    }

    # 2. 回退到 GitHub API，并单独识别 HTTP 403/429 频率超限
    $apiUrl = "https://api.github.com/repos/$Repo/releases/latest"
    $tmpBody = Join-Path $env:TEMP ("mpv-api-" + [Guid]::NewGuid().ToString("N") + ".json")
    try {
        $apiCode = & curl.exe -sS --max-time 15 @curlProxyArgs -o $tmpBody -w "%{http_code}" -H "Accept: application/vnd.github+json" -H "User-Agent: mpv-zh-CN-updater" $apiUrl 2>$null
        if ($LASTEXITCODE -ne 0) {
            throw "无法连接到 GitHub，请检查网络或切换「启用更新代理」后重试。"
        }
        $apiCode = [string]$apiCode
        if ($apiCode -eq "403" -or $apiCode -eq "429") {
            throw "GitHub API 请求频率超限（HTTP $apiCode），当前出口 IP 已达每小时限额，请稍后再试或切换代理节点。"
        }
        if ($apiCode -ne "200" -or -not (Test-Path $tmpBody)) {
            throw "获取最新版本信息失败（HTTP $apiCode），请检查网络或代理设置。"
        }
        $jsonText = Get-Content -Raw -Encoding UTF8 $tmpBody
        if ([string]::IsNullOrWhiteSpace($jsonText)) {
            throw "获取到的版本信息为空，请稍后重试。"
        }
        return ($jsonText | ConvertFrom-Json)
    } finally {
        Remove-Item -Path $tmpBody -Force -ErrorAction SilentlyContinue
    }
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

    # 3. 断点续传下载压缩包与校验文件
    $cacheRoot = Join-Path $env:TEMP "mpv-update-cache"
    $safeTag = ($latestTag -replace '[^a-zA-Z0-9._-]', '_')
    $tempRoot = Join-Path $cacheRoot $safeTag
    New-Item -ItemType Directory -Path $tempRoot -Force | Out-Null

    # 清理其他旧版本的残留下载缓存，仅保留当前目标版本的续传缓存
    Get-ChildItem -Path $cacheRoot -Directory -ErrorAction SilentlyContinue | Where-Object { $_.Name -ne $safeTag } | ForEach-Object {
        Remove-Item -Path $_.FullName -Recurse -Force -ErrorAction SilentlyContinue
    }

    $zipPath = Join-Path $tempRoot $zipAsset.name
    $extractDir = Join-Path $tempRoot "extracted"
    $expectedSize = if ($zipAsset.size) { [int64]$zipAsset.size } else { 0 }

    function Invoke-DownloadZip([bool]$allowResume) {
        $existingSize = if (Test-Path $zipPath) { (Get-Item $zipPath).Length } else { 0 }

        if ($allowResume -and $existingSize -gt 0 -and $expectedSize -gt 0 -and $existingSize -eq $expectedSize) {
            $mb = [math]::Round($existingSize / 1MB, 1)
            Write-Host "[3/5] 检测到已完整下载的缓存包 ($mb MB)，跳过下载直接校验..." -ForegroundColor Green
            return
        }

        if ($allowResume -and $existingSize -gt 0 -and $expectedSize -gt 0 -and $existingSize -gt $expectedSize) {
            Remove-Item -Path $zipPath -Force -ErrorAction SilentlyContinue
            $existingSize = 0
        }

        $resumeArgs = @()
        if ($allowResume -and $existingSize -gt 0) {
            $doneMb = [math]::Round($existingSize / 1MB, 1)
            if ($expectedSize -gt 0) {
                $totalMb = [math]::Round($expectedSize / 1MB, 1)
                Write-Host "[3/5] 检测到上次中断的下载（已下载 $doneMb MB / $totalMb MB），正在从中断处继续..." -ForegroundColor Yellow
            } else {
                Write-Host "[3/5] 检测到上次中断的下载（已下载 $doneMb MB），正在从中断处继续..." -ForegroundColor Yellow
            }
            $resumeArgs = @("-C", "-")
        } else {
            Remove-Item -Path $zipPath -Force -ErrorAction SilentlyContinue
            Write-Host "[3/5] 正在下载 $($zipAsset.name)..."
        }

        & curl.exe -fL --retry 3 --retry-delay 2 --progress-bar @resumeArgs @curlProxyArgs -o $zipPath $zipAsset.browser_download_url
        if ($LASTEXITCODE -ne 0 -or -not (Test-Path $zipPath)) {
            throw "下载更新包中断或失败。已保留当前下载进度，下次检查更新将自动从中断处继续。"
        }
    }

    Invoke-DownloadZip $true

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
                    Write-Host "      缓存文件 SHA-256 不一致，正在清除损坏缓存并重新下载..." -ForegroundColor Yellow
                    Invoke-DownloadZip $false
                    $actualHash = (Get-FileHash -Path $zipPath -Algorithm SHA256).Hash.ToUpperInvariant()
                    if ($expectedHash -ne $actualHash) {
                        Remove-Item -Path $zipPath -Force -ErrorAction SilentlyContinue
                        throw "SHA-256 校验失败！预期: $expectedHash，实际: $actualHash。已中止更新以保护现有文件。"
                    }
                }
                Write-Host "      SHA-256 校验通过。" -ForegroundColor Green
            }
        }
    }

    # 4. 解压并安全替换（保留用户个人配置，并清理旧版本多余文件）
    Write-Host "[4/5] 正在解压并更新程序文件（保留个人配置）..."
    if (Test-Path $extractDir) {
        Remove-Item -Path $extractDir -Recurse -Force -ErrorAction SilentlyContinue
    }
    Expand-Archive -Path $zipPath -DestinationPath $extractDir -Force

    $preserveRelativePaths = @(
        "portable_config\mpv.conf",
        "portable_config\input.conf",
        "portable_config\script-opts\modernz.conf",
        "portable_config\script-opts\thumbfast.conf",
        "portable_config\script-opts\updater.conf",
        "portable_config\script-opts\autoload.conf",
        "portable_config\script-opts\ai_sub.json"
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

    # 清理旧版本遗留的不必要或已合并文件
    $obsoleteFiles = @(
        "LICENSE",
        "LICENSE.GPL",
        "LICENSE.LGPL",
        "COPYING",
        "Copyright",
        "README.md",
        "build-details.md",
        "portable_config\scripts\modernz_persist.lua"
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
