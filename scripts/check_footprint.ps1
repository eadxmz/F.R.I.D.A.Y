$proc = Get-Process -Name "friday" -ErrorAction SilentlyContinue
if (-not $proc) {
    Write-Host "F.R.I.D.A.Y. is not currently running." -ForegroundColor Yellow
    exit 1
}

Write-Host "Monitoring F.R.I.D.A.Y. resource footprint (Ctrl+C to stop)..." -ForegroundColor Cyan
while ($true) {
    $p = Get-Process -Name "friday" -ErrorAction SilentlyContinue
    if (-not $p) {
        Write-Host "Process exited." -ForegroundColor Red
        break
    }
    $wsMB = [math]::Round($p.WorkingSet64 / 1MB, 2)
    $pmMB = [math]::Round($p.PrivateMemorySize64 / 1MB, 2)
    $cpu  = [math]::Round($p.CPU, 2)
    $ts   = Get-Date -Format "HH:mm:ss"
    $color = if ($wsMB -le 12.0) { "Green" } else { "Yellow" }
    Write-Host "[$ts] WorkingSet: ${wsMB} MB | PrivateBytes: ${pmMB} MB | TotalCPU: ${cpu}s" -ForegroundColor $color
    Start-Sleep -Seconds 2
}
