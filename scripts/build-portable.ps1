# Собирает portable-версию Media54 после `bun run tauri build`:
#   dist-portable/Media54/                      — распакованный portable-каталог
#   dist-portable/Media54_<ver>_x64_portable.zip
#   dist-portable/Media54_<ver>_x64_portable.exe — один self-extracting exe
# Внутри: media54.exe, bin/ (mpv, ffmpeg, ffprobe, poppler) и projector/ (helper + Qt).

param(
    [string]$ReleaseDir = (Join-Path $PSScriptRoot "..\src-tauri\target\release"),
    [string]$OutputDir = (Join-Path $PSScriptRoot "..\dist-portable")
)

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

$root = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot ".."))
$releaseDirFull = [System.IO.Path]::GetFullPath($ReleaseDir)
$outputDirFull = [System.IO.Path]::GetFullPath($OutputDir)

$confPath = Join-Path $root "src-tauri\tauri.conf.json"
$conf = Get-Content $confPath -Raw | ConvertFrom-Json
$productName = $conf.productName
$version = $conf.version

$appExe = Join-Path $releaseDirFull "media54.exe"
if (-not (Test-Path $appExe)) {
    throw "Не найден $appExe. Сначала выполните: bun run tauri build"
}

$runtimeBin = Join-Path $root "native\runtime\win64\bin"
$requiredRuntime = @("mpv.exe", "ffmpeg.exe", "ffprobe.exe", "pdftoppm.exe", "pdfinfo.exe")
$missing = $requiredRuntime | Where-Object { -not (Test-Path (Join-Path $runtimeBin $_)) }
if ($missing) {
    Write-Host "Windows runtime не найден, скачиваю..."
    & powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $root "scripts\fetch-windows-runtime.ps1")
    if ($LASTEXITCODE -ne 0) { throw "Не удалось скачать Windows runtime" }
}

$qtStage = Join-Path $root "src-tauri\gen\projector-qt"
if (-not (Test-Path (Join-Path $qtStage "media54-projector-helper.exe")) -or
    -not (Test-Path (Join-Path $qtStage "platforms\qwindows.dll"))) {
    throw "Не найден развёрнутый Qt-helper в $qtStage. Выполните bun run tauri build."
}

if (Test-Path $outputDirFull) { Remove-Item -Recurse -Force $outputDirFull }
New-Item -ItemType Directory -Force -Path $outputDirFull | Out-Null

$portableDir = Join-Path $outputDirFull $productName
New-Item -ItemType Directory -Force -Path (Join-Path $portableDir "bin") | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $portableDir "projector") | Out-Null

Write-Host "Сборка portable-каталога..."
Copy-Item $appExe (Join-Path $portableDir "media54.exe") -Force
Copy-Item (Join-Path $runtimeBin "*") (Join-Path $portableDir "bin") -Recurse -Force
Copy-Item (Join-Path $qtStage "*") (Join-Path $portableDir "projector") -Recurse -Force

$guide = @"
Media54 $version (portable)

Запуск: media54.exe
Вся необходимая начинка лежит рядом:
  bin\       — mpv, ffmpeg, ffprobe, poppler (PDF)
  projector\ — Qt-helper и Qt DLL/плагины

Настройки и коллекции хранятся в %APPDATA%\com.sizoff.media54
(как у установленной версии), поэтому обновление portable-сборки их не удалит.
"@
Set-Content -Path (Join-Path $portableDir "README.txt") -Value $guide -Encoding UTF8

function Find-7Zip {
    $cmd = Get-Command 7z.exe -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($cmd) { return $cmd.Source }
    foreach ($p in @("C:\Program Files\7-Zip\7z.exe", "C:\Program Files (x86)\7-Zip\7z.exe")) {
        if (Test-Path $p) { return $p }
    }
    return $null
}

$sevenZip = Find-7Zip
$zipPath = Join-Path $outputDirFull ("{0}_{1}_x64_portable.zip" -f $productName, $version)
if ($sevenZip) {
    Write-Host "Упаковка portable zip..."
    Push-Location $outputDirFull
    try {
        & $sevenZip a -tzip -mx=5 -y $zipPath $productName | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "7-Zip не смог создать zip" }
    } finally {
        Pop-Location
    }
} else {
    Write-Host "7-Zip не найден — создаю zip через Compress-Archive..."
    Compress-Archive -Path $portableDir -DestinationPath $zipPath -CompressionLevel Optimal
}

function Find-Makensis {
    $cmd = Get-Command makensis.exe -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($cmd) { return $cmd.Source }
    $tauriDir = Join-Path $env:LOCALAPPDATA "tauri"
    if (Test-Path $tauriDir) {
        $nsisDir = Get-ChildItem $tauriDir -Directory -Filter "NSIS-*" -ErrorAction SilentlyContinue |
            Where-Object { $_.Name -match '^NSIS-\d' } |
            Sort-Object Name -Descending | Select-Object -First 1
        if ($nsisDir) {
            $candidate = Join-Path $nsisDir.FullName "makensis.exe"
            if (Test-Path $candidate) { return $candidate }
        }
    }
    return $null
}

$makensis = Find-Makensis
$portableExe = Join-Path $outputDirFull ("{0}_{1}_x64_portable.exe" -f $productName, $version)
if ($makensis) {
    Write-Host "Сборка одного portable exe (NSIS, может занять несколько минут)..."
    $buildId = Get-Date -Format "yyyyMMddHHmmssfff"
    $icon = Join-Path $root "resources\icon.ico"
    $nsiPath = Join-Path $outputDirFull "portable.nsi"
    $nsi = @"
Unicode True
RequestExecutionLevel user
OutFile "$portableExe"
Name "$productName $version Portable"
!define PAYLOAD_DIR "$portableDir"
!define BUILD_ID "$buildId"
!define VERSION "$version"
Icon "$icon"
WindowIcon on
ShowInstDetails nevershow
AutoCloseWindow true
SetCompressor /SOLID lzma
SetCompressorDictSize 64

Function .onInit
    ReadEnvStr `$0 "LOCALAPPDATA"
    StrCpy `$R1 "`$0\Media54\portable\`${VERSION}"
    StrCpy `$R0 "extract"
    StrCpy `$R2 ""
    ClearErrors
    FileOpen `$R3 "`$R1\portable.marker" r
    IfErrors init_done
    FileRead `$R3 `$R2
    FileClose `$R3
    StrCmp `$R2 "`${BUILD_ID}" init_launch
    Goto init_done
init_launch:
    StrCpy `$R0 "launch"
init_done:
FunctionEnd

Section
    StrCmp `$R0 "launch" launch
    RMDir /r `$R1
    CreateDirectory `$R1
    SetOutPath `$R1
    File /r "`${PAYLOAD_DIR}\*.*"
    FileOpen `$R3 "`$R1\portable.marker" w
    FileWrite `$R3 "`${BUILD_ID}"
    FileClose `$R3
launch:
    Exec '"`$R1\media54.exe"'
SectionEnd
"@
    Set-Content -Path $nsiPath -Value $nsi -Encoding UTF8
    & $makensis $nsiPath | Select-Object -Last 12
    if ($LASTEXITCODE -ne 0) { throw "makensis завершился с ошибкой" }
    Remove-Item -Force $nsiPath
} else {
    Write-Host "makensis не найден (NSIS ставится вместе с Tauri) — single-file portable exe пропущен."
}

Write-Host "Готово:"
Get-ChildItem $outputDirFull | Select-Object Name, @{n = "MB"; e = { [math]::Round($_.Length / 1MB, 1) } }
