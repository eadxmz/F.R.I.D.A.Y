$ErrorActionPreference = "Stop"

$ToolDir = Join-Path $PSScriptRoot "..\tools\ffmpeg"
if (-not (Test-Path $ToolDir)) {
    New-Item -ItemType Directory -Path $ToolDir -Force | Out-Null
}

$FfmpegExe  = Join-Path $ToolDir "ffmpeg.exe"
$FfprobeExe = Join-Path $ToolDir "ffprobe.exe"

if ((Test-Path $FfmpegExe) -and (Test-Path $FfprobeExe)) {
    Write-Host "FFmpeg and FFprobe already present in $ToolDir" -ForegroundColor Green
    exit 0
}

$ZipUrl  = "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip"
$ZipPath = Join-Path $ToolDir "ffmpeg-release-essentials.zip"
$TempDir = Join-Path $ToolDir "_extract_tmp"

Write-Host "Downloading compact static FFmpeg/FFprobe essentials (~85 MB)..." -ForegroundColor Cyan
Invoke-WebRequest -Uri $ZipUrl -OutFile $ZipPath

if (Test-Path $TempDir) {
    Remove-Item -Path $TempDir -Recurse -Force
}
Expand-Archive -Path $ZipPath -DestinationPath $TempDir -Force

$FoundFfmpeg  = Get-ChildItem -Path $TempDir -Recurse -Filter "ffmpeg.exe"  | Select-Object -First 1
$FoundFfprobe = Get-ChildItem -Path $TempDir -Recurse -Filter "ffprobe.exe" | Select-Object -First 1

if (-not $FoundFfmpeg -or -not $FoundFfprobe) {
    throw "Could not locate ffmpeg.exe / ffprobe.exe inside downloaded archive."
}

Move-Item -Path $FoundFfmpeg.FullName  -Destination $FfmpegExe  -Force
Move-Item -Path $FoundFfprobe.FullName -Destination $FfprobeExe -Force

Remove-Item -Path $TempDir -Recurse -Force -ErrorAction SilentlyContinue
Remove-Item -Path $ZipPath -Force -ErrorAction SilentlyContinue

$TotalMB = [math]::Round((((Get-Item $FfmpegExe).Length + (Get-Item $FfprobeExe).Length) / 1MB), 2)
Write-Host "Installed compact FFmpeg + FFprobe in $ToolDir (${TotalMB} MB total)." -ForegroundColor Green
