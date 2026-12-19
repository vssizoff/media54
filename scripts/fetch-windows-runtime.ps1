# Скачивает Windows-бинарники, необходимые Media54:
#   mpv (воспроизведение и вывод видео в проектор),
#   ffmpeg + ffprobe (превью, waveform, метаданные),
#   poppler pdftoppm + pdfinfo (PDF-презентации).
# Результат складывается в native/runtime/win64/bin и затем пакуется
# Tauri-бандлером (см. src-tauri/tauri.windows.conf.json).

param(
    [string]$OutputDir = (Join-Path $PSScriptRoot "..\native\runtime\win64\bin"),
    [switch]$Force
)

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

$requiredFiles = @("mpv.exe", "ffmpeg.exe", "ffprobe.exe", "pdftoppm.exe", "pdfinfo.exe")
if (-not $Force) {
    $present = $true
    foreach ($name in $requiredFiles) {
        if (-not (Test-Path (Join-Path $OutputDir $name))) { $present = $false; break }
    }
    if ($present) {
        Write-Host "Windows runtime already fetched: $OutputDir"
        exit 0
    }
}

function Get-LatestAsset {
    param([string]$Repo, [scriptblock]$Predicate)
    $headers = @{ "User-Agent" = "media54-build"; "Accept" = "application/vnd.github+json" }
    $release = Invoke-RestMethod -Headers $headers -Uri "https://api.github.com/repos/$Repo/releases/latest"
    $asset = $release.assets | Where-Object $Predicate | Select-Object -First 1
    if (-not $asset) {
        throw "Не найден подходящий asset в последнем релизе $Repo"
    }
    return $asset
}

function Find-7Zip {
    $cmd = Get-Command 7z.exe -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($cmd) { return $cmd.Source }
    foreach ($p in @(
        "C:\Program Files\7-Zip\7z.exe",
        "C:\Program Files (x86)\7-Zip\7z.exe"
    )) {
        if (Test-Path $p) { return $p }
    }
    throw "Не найден 7-Zip (7z.exe). Установите 7-Zip или добавьте его в PATH."
}

function Find-Dumpbin {
    $vswhere = "C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe"
    if (Test-Path $vswhere) {
        $vsPath = & $vswhere -latest -products * -property installationPath 2>$null
        if ($vsPath) {
            $dump = Get-ChildItem (Join-Path $vsPath "VC\Tools\MSVC") -Recurse -Filter dumpbin.exe -ErrorAction SilentlyContinue |
                Where-Object { $_.FullName -match 'Hostx64\\x64' } |
                Select-Object -First 1
            if ($dump) { return $dump.FullName }
        }
    }
    $cmd = Get-Command dumpbin.exe -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($cmd) { return $cmd.Source }
    return $null
}

function Get-DllClosure {
    param([string]$BinDir, [string[]]$Roots)
    $dumpbin = Find-Dumpbin
    if (-not $dumpbin) { return $null }
    $seen = New-Object "System.Collections.Generic.HashSet[string]"
    $queue = New-Object "System.Collections.Generic.Queue[string]"
    foreach ($r in $Roots) { $queue.Enqueue($r) }
    $needed = New-Object System.Collections.Generic.List[string]
    while ($queue.Count -gt 0) {
        $name = $queue.Dequeue()
        if (-not $seen.Add($name.ToLowerInvariant())) { continue }
        $path = Join-Path $BinDir $name
        if (-not (Test-Path $path)) { continue }
        $needed.Add($name)
        $lines = & $dumpbin /dependents $path 2>$null
        foreach ($line in $lines) {
            if ($line -match '^\s+(\S+\.dll)\s*$') {
                $dep = $Matches[1]
                $local = Get-ChildItem $BinDir -Filter $dep -ErrorAction SilentlyContinue | Select-Object -First 1
                if ($local) { $queue.Enqueue($local.Name) }
            }
        }
    }
    return $needed
}

$sevenZip = Find-7Zip
$work = Join-Path ([System.IO.Path]::GetTempPath()) ("media54-runtime-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $work | Out-Null

try {
    $staging = Join-Path $work "out"
    New-Item -ItemType Directory -Force -Path $staging | Out-Null

    # 1. mpv
    Write-Host "Скачивание mpv..."
    $mpv = Get-LatestAsset -Repo "shinchiro/mpv-winbuild-cmake" -Predicate {
        $_.name -match '^mpv-x86_64-\d' -and $_.name -notmatch 'dev|v3'
    }
    $mpvArc = Join-Path $work "mpv.7z"
    & curl.exe -fLsS --retry 3 -o $mpvArc $mpv.browser_download_url
    if ($LASTEXITCODE -ne 0) { throw "Ошибка скачивания mpv" }
    $mpvExtract = Join-Path $work "mpv"
    & $sevenZip x -y "-o$mpvExtract" $mpvArc mpv.exe d3dcompiler_43.dll | Out-Null
    Copy-Item (Join-Path $mpvExtract "mpv.exe") $staging -Force
    $d3d = Join-Path $mpvExtract "d3dcompiler_43.dll"
    if (Test-Path $d3d) { Copy-Item $d3d $staging -Force }

    # 2. ffmpeg + ffprobe (shared, 8.1 stable GPL)
    Write-Host "Скачивание ffmpeg/ffprobe..."
    $ffm = Get-LatestAsset -Repo "FFmpeg-Builds/FFmpeg-Builds" -Predicate {
        $_.name -match '^ffmpeg-n8\.1-latest-win64-gpl-shared-8\.1\.zip$'
    }
    if (-not $ffm) {
        $ffm = Get-LatestAsset -Repo "FFmpeg-Builds/FFmpeg-Builds" -Predicate {
            $_.name -match '^ffmpeg-n\d+\.\d+-latest-win64-gpl-shared-\d+\.\d+\.zip$'
        }
    }
    $ffmArc = Join-Path $work "ffmpeg.zip"
    & curl.exe -fLsS --retry 3 -o $ffmArc $ffm.browser_download_url
    if ($LASTEXITCODE -ne 0) { throw "Ошибка скачивания ffmpeg" }
    $ffmExtract = Join-Path $work "ffmpeg"
    & $sevenZip x -y "-o$ffmExtract" $ffmArc "*/bin/*" | Out-Null
    $ffmBin = Get-ChildItem $ffmExtract -Recurse -Directory -Filter bin | Select-Object -First 1
    if (-not $ffmBin) { throw "В архиве ffmpeg не найден каталог bin" }
    Copy-Item (Join-Path $ffmBin.FullName "ffmpeg.exe") $staging -Force
    Copy-Item (Join-Path $ffmBin.FullName "ffprobe.exe") $staging -Force
    Get-ChildItem $ffmBin.FullName -Filter "*.dll" | ForEach-Object {
        Copy-Item $_.FullName $staging -Force
    }

    # 3. poppler (pdftoppm + pdfinfo + только нужные DLL)
    Write-Host "Скачивание poppler..."
    $pop = Get-LatestAsset -Repo "oschwartz10612/poppler-windows" -Predicate {
        $_.name -match '^Release-.*\.zip$'
    }
    $popArc = Join-Path $work "poppler.zip"
    & curl.exe -fLsS --retry 3 -o $popArc $pop.browser_download_url
    if ($LASTEXITCODE -ne 0) { throw "Ошибка скачивания poppler" }
    $popExtract = Join-Path $work "poppler"
    & $sevenZip x -y "-o$popExtract" $popArc "*/Library/bin/*" | Out-Null
    $popBin = Get-ChildItem $popExtract -Recurse -Directory -Filter bin | Select-Object -First 1
    if (-not $popBin) { throw "В архиве poppler не найден каталог Library\bin" }
    $closure = Get-DllClosure -BinDir $popBin.FullName -Roots @("pdftoppm.exe", "pdfinfo.exe")
    if ($closure -and $closure.Count -gt 0) {
        foreach ($name in $closure) {
            Copy-Item (Join-Path $popBin.FullName $name) $staging -Force
        }
    } else {
        Write-Host "dumpbin не найден — копируются все DLL poppler."
        Copy-Item (Join-Path $popBin.FullName "pdftoppm.exe") $staging -Force
        Copy-Item (Join-Path $popBin.FullName "pdfinfo.exe") $staging -Force
        Get-ChildItem $popBin.FullName -Filter "*.dll" | ForEach-Object {
            Copy-Item $_.FullName $staging -Force
        }
    }

    # Проверка обязательных файлов и замена выходного каталога.
    foreach ($required in $requiredFiles) {
        if (-not (Test-Path (Join-Path $staging $required))) {
            throw "В рантайме отсутствует обязательный файл $required"
        }
    }
    $outFull = [System.IO.Path]::GetFullPath($OutputDir)
    if (Test-Path $outFull) { Remove-Item -Recurse -Force $outFull }
    New-Item -ItemType Directory -Force -Path $outFull | Out-Null
    Copy-Item (Join-Path $staging "*") $outFull -Recurse -Force
    Write-Host "Готово: $outFull"
} finally {
    Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
}
