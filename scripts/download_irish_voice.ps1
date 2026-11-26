$ErrorActionPreference = "Stop"

$PiperDir = Join-Path $PSScriptRoot "..\models\piper"
if (-not (Test-Path $PiperDir)) {
    New-Item -ItemType Directory -Path $PiperDir -Force | Out-Null
}

$PiperZipUrl = "https://github.com/rhasspy/piper/releases/download/2023.11.14-2/piper_windows_amd64.zip"
$PiperZip    = Join-Path $PiperDir "piper_windows_amd64.zip"
$PiperExe    = Join-Path $PiperDir "piper.exe"

if (-not (Test-Path $PiperExe)) {
    Write-Host "Downloading Piper TTS Windows runtime (~21 MB)..." -ForegroundColor Cyan
    Invoke-WebRequest -Uri $PiperZipUrl -OutFile $PiperZip
    Expand-Archive -Path $PiperZip -DestinationPath $PiperDir -Force
    $Nested = Join-Path $PiperDir "piper\*"
    if (Test-Path (Join-Path $PiperDir "piper")) {
        Move-Item -Path $Nested -Destination $PiperDir -Force
        Remove-Item -Path (Join-Path $PiperDir "piper") -Recurse -Force
    }
    Remove-Item -Path $PiperZip -Force -ErrorAction SilentlyContinue
}

$VoiceOnnxUrl = "https://huggingface.co/rhasspy/piper-voices/resolve/v1.0.0/en/en_GB/jenny_dioco/medium/en_GB-jenny_dioco-medium.onnx?download=true"
$VoiceJsonUrl = "https://huggingface.co/rhasspy/piper-voices/resolve/v1.0.0/en/en_GB/jenny_dioco/medium/en_GB-jenny_dioco-medium.onnx.json?download=true"

$OnnxDest = Join-Path $PiperDir "en_GB-jenny_dioco-medium.onnx"
$JsonDest = Join-Path $PiperDir "en_GB-jenny_dioco-medium.onnx.json"

if (-not (Test-Path $OnnxDest)) {
    Write-Host "Downloading Irish female neural voice model (Jenny Dioco, ~63 MB)..." -ForegroundColor Cyan
    Invoke-WebRequest -Uri $VoiceOnnxUrl -OutFile $OnnxDest
}
if (-not (Test-Path $JsonDest)) {
    Invoke-WebRequest -Uri $VoiceJsonUrl -OutFile $JsonDest
}

Write-Host "Offline Irish female voice ready in $PiperDir (~84 MB total)." -ForegroundColor Green
