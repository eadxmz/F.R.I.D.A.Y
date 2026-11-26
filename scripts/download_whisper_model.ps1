$ModelDir = Join-Path $PSScriptRoot "..\models"
if (-not (Test-Path $ModelDir)) {
    New-Item -ItemType Directory -Path $ModelDir | Out-Null
}
$Dest = Join-Path $ModelDir "ggml-tiny.en-q5_1.bin"
$Url  = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-tiny.en-q5_1.bin"

Write-Host "Downloading quantized Whisper tiny.en (q5_1, ~31 MB) to $Dest ..." -ForegroundColor Cyan
Invoke-WebRequest -Uri $Url -OutFile $Dest
Write-Host "Done! Build with: cargo build --release --features local-whisper" -ForegroundColor Green
