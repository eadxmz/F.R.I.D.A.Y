# F.R.I.D.A.Y. — Local Self-Learning Windows Assistant

Ultra-lightweight (<10 MB idle RAM, <120 MB total disk with offline Irish neural TTS) native Rust desktop assistant built for low-resource Windows laptops.

## Quick Start (Windows PowerShell)

```powershell
# 1. Build optimized standalone binary (~3-5 MB)
cargo build --release

# 2. (Optional, ~84 MB) Download the offline Irish female neural voice (Jenny Dioco)
powershell -ExecutionPolicy Bypass -File .\scripts\download_irish_voice.ps1

# 3. Launch F.R.I.D.A.Y.
.\target\release\friday.exe
```

## Hotkeys & Commands

* **`Alt + Space`** (or click the top HUD pill): Open the interactive Command Bar (`Up`/`Down` recalls history, `Esc` closes).
* **`Ctrl + Space`**: Interrupt TTS (barge-in) / toggle local voice state.
* **`Alt + Shift + S`**: Zero-copy DXGI screen OCR to clipboard.
* **`Alt + Shift + E`**: Offline Rust/Python/Win32 traceback diagnostics.
* **`Alt + Shift + N`**: Numbered UIAutomation click overlay (`click <N>`).

### Built-in & Self-Learning Commands
* **Apps & Websites:** `chrome`, `open notepad`, `www.google.com`, `github.com`, `g rust rusqlite`
* **Teach Workflows:** `teach work -> open code; open https://github.com; open spotify`
* **Fix Typos Forever:** `learn gogle -> www.google.com`
* **Habit Suggestions:** `suggest` / `routine`
* **Inline Math:** `= 1450 * 0.18` or `(24 + 16) / 5`
* **QoL Tools:** `kill chrome`, `ip`, `empty bin`, `clip`, `lock`, `sleep`, `say Hello boss`, `trim ram`
* **Study & Dev Modes:** `study mode`, `dev mode`, `start pomodoro physics`, `formula for doppler`
