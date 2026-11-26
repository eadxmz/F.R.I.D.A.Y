param(
    [switch]$Disable
)

$RunKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
$Name   = "FRIDAYCore"
$Exe    = Resolve-Path (Join-Path $PSScriptRoot "..\target\release\friday.exe") -ErrorAction SilentlyContinue

if ($Disable) {
    Remove-ItemProperty -Path $RunKey -Name $Name -ErrorAction SilentlyContinue
    Write-Host "Removed F.R.I.D.A.Y. from Windows startup." -ForegroundColor Yellow
} else {
    if (-not $Exe) {
        Write-Host "Build release binary first: cargo build --release" -ForegroundColor Red
        exit 1
    }
    Set-ItemProperty -Path $RunKey -Name $Name -Value "`"$($Exe.Path)`""
    Write-Host "Registered F.R.I.D.A.Y. for Windows startup: $($Exe.Path)" -ForegroundColor Green
}
