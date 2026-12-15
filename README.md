# F.R.I.D.A.Y. — 100% Local Algorithmic Windows Assistant

Ultra-lightweight (**< 25 MB idle RAM**, **0.0% idle CPU**, **< 250 MB typical total footprint**, strictly **< 1.5 GB** budget) native Rust Windows desktop assistant built for low-spec hardware using **pure software algorithms** — strictly zero cloud APIs, zero LLMs, and zero neural chat models.

---

## Architecture Highlights

1. **Direct2D + DirectWrite + DirectComposition 3-State Orb HUD & Custom Tray Menu (`src/hud.rs`, `src/tray_menu.rs`)**
   - **Custom Icon & Crisp `Cascadia Code` Typography (`assets/friday.ico`, `build.rs`):** Embedded multi-resolution app icon across taskbar, system tray, and window frame; Per-Monitor DPI v2 scaling with DirectComposition and automatic WARP / `UpdateLayeredWindow` fallback for low-spec GPUs.
   - **Custom Direct2D Themed System Tray Menu (`src/tray_menu.rs`):** Replaces stock Win32 menus with a frameless rounded Direct2D layered popup positioned via `Shell_NotifyIconGetRect` (clamped cleanly inside the monitor work area), 100 ms ease-out fade-in, live status pills, mute/lock/study toggles, and a greyed-out **locked `Quit F.R.I.D.A.Y.` row** while Study Mode is active.
   - **Flicker-Free 3-State Lifecycle & QoL (`0%` Idle CPU):**
     - **State 1 — Collapsed Round Orb:** Sleek 42x42 px draggable orb (coordinates persisted in SQLite).
     - **State 2 — Hover Pill:** 140 ms expand / 420 ms pointer-leave hysteresis eliminates hover boundary flickering; tooltips render in a reserved lower status strip showing live file-index status, Study/Namaz countdown, and `MUTE` badge.
     - **State 3 — Command Palette & Scrollable Drawer:** `Alt + Space` focuses cleanly, inspects clipboard context on open, displays `Repair Irish Voice` alert banners if Piper fails self-test, supports interactive **`?` / `help` cheat-sheet**, and renders live progress bars plus **`Speak` / `Stop`**, **`Copy`**, and **`Clear`** controls.
   - **Game / Focus Lock (`Alt + Shift + G`):** Locks F.R.I.D.A.Y. into a ~30% opacity click-through ghost orb (`WS_EX_TRANSPARENT` + `HTTRANSPARENT`).
2. **Offline Irish Female Voice, Spoken/Slang Normalizer & WASAPI Capture (`src/voice.rs`)**
   - **Verified Piper Neural TTS (`en_GB-jenny_dioco-medium.onnx`):** Performs a non-blocking startup Piper self-test (`Ready.`) and refuses silent fallback into robotic Microsoft SAPI/David voices (surfacing a one-click **`Repair Irish Voice`** banner if missing or broken). Streams raw PCM (`--output-raw`) to **WASAPI** via pipelined sentence-chunked synthesis (`stop talking`, `pause talking`, `resume talking`, `next sentence`, tray Mute toggle).
   - **Spoken & Slang Command Normalizer:** Strips wake words, trailing punctuation (`"Open Zen."` -> `"Open Zen"`), and conversational/casual fillers (`"yo friday bro lock in please"` -> `"enable study mode"`), snaps phonetic/Damerau-Levenshtein typos (`"open then"` -> `"open zen"`), and sanitizes paths/symbols for natural speech.
   - **WASAPI 16 kHz Capture + Mic Privacy Guard:** Checks Windows ConsentStore (`HKCU`/`HKLM`); if denied, displays **`Enable Microphone`** (`ms-settings:privacy-microphone`) + **`Retry Mic`**.
3. **Multi-Layer Screen Reader & Capture Exclusion (`src/vision_ocr.rs`)**
   - Excludes F.R.I.D.A.Y. HUD windows from screen capture (`WDA_EXCLUDEFROMCAPTURE` + temporary HUD hide during captures) so OCR never reads F.R.I.D.A.Y. itself.
   - Combines **Layer 1 UIAutomation** (`TextPattern`/`ValuePattern`/`Name`), **Layer 2 DXGI + Preprocessing** (auto dark-mode inversion, contrast stretch, 2x bilinear upscale + offline `Windows.Media.Ocr`), and **Layer 3 Math Layout Reconstruction**.
4. **Tiered `solve` Engine + Tier-3 Google AI Mode Escalation (`src/solver.rs`, `src/router.rs`, `src/coach.rs`)**
   - **Tier 1 (< 5 ms Local):** Strips command verbs (`solve 6+7` -> `13`), handles algebra, systems, calculus, units, matrices, NEET/JEE Physics & Chemistry equations, `solve screen` MCQ/numerical parsing, and FTS5/BM25 NCERT vault cards.
   - **Tier 2 (< 1.5 s RAM Private Research):** Searches ephemeral WinHTTP providers and extracts Readability/TextRank answers in memory.
   - **Tier 3 (Google AI Mode `udm=50` Escalation):** Triggered automatically when Tier 1 & Tier 2 cannot solve a complex problem or manually via `ask ai mode <q>` / `<q> --ai`; registers query tokens with `study_guard` so Study Mode stays happy and offers a one-click **`Read Answer to Drawer`** capture.
5. **Conversational Engine, Upgraded Private Search & Image Intel (`src/chat.rs`, `src/private_search.rs`, `src/image_intel.rs`)**
   - **Conversational Engine (`src/chat.rs`):** Witty, stateful greetings, casual Gen Z/Alpha banter (`yo`, `bet`, `no cap`, `fr`, `vibe check`, `am i cooked`), check-ins, jokes, follow-ups, and study-aware nudges.
   - **Ephemeral Private Search (`src/private_search.rs`):** Normalizes slang/elongations (`"nahhhhh"` -> `"nah"`), queries zero-history WinHTTP endpoints (DuckDuckGo HTML/Instant JSON, Wikipedia full sections API, Wiktionary, StackExchange, MDN, docs.rs, Brave HTML, custom SearXNG), and summarizes top pages in RAM.
   - **Image Intel (`src/image_intel.rs`, `src/media_fetch.rs`):** Local WIC/clipboard analysis (`dHash`, palette, luma, EXIF, OCR) plus RAM-only Wikimedia Commons / Openverse raster image fetching (`> 500px`, magic-byte validated) and pure-Rust quantitative chart PNG plotting (`y = log10(x)`, `ln(x)`).
6. **Research-Backed OOXML Docs, Context Formatting & Millisecond Content Search (`src/doc_gen.rs`, `src/ooxml_zip.rs`, `src/fast_search.rs`, `src/artcraft.rs`)**
   - **Content-First 4-Stage Docs/Decks/Sheets (`src/doc_gen.rs`):** Computes local math/STEM tables (e.g. exact log tables + chart), fetches structured Wikipedia/web sections + Wikimedia visuals in RAM, rejects boilerplate via strict anti-filler guards, writes valid Deflate-compressed `.docx` / `.pptx` / formula-backed `.xlsx` (real Excel `=LOG10`/`=LN`/`=LOG`/`=SUM` formulas, frozen panes, AutoFilter) / `.pdf` (via `wordcraft-cli convert`) under `%USERPROFILE%\Documents\FRIDAY_Exports\`, and shows **`Open File`** + **`Open Folder`** drawer buttons.
   - **Context-Aware Blueprints:** Automatically applies distinct Academic (`Times New Roman`, `#0F2942`), Formal/Business (`Calibri`, `#0B3954`), or Informal (`Segoe UI`, vibrant palette) styles across Word and 16:9 PowerPoint slides.
   - **`FastFileIndex` (`src/fast_search.rs`):** Live indexing progress status in HUD footer, extension filters (`find word`, `find excel`, `find pdf`), and pure-Rust **inside-document content search (`find inside <keyword>` / `search docs for <keyword>`)** across `.docx`/`.xlsx`/`.pptx`/`.pdf` (including `FlateDecode` PDF streams via `flate2`) backed by SQLite FTS5 `doc_content_fts`.
7. **Tamper-Proof Autonomous NEET Study Mode, Companion Watchdog & Jafari Namaz (`src/study_guard.rs`, `src/watchdog.rs`, `src/bin/friday_watchdog.rs`, `src/namaz.rs`)**
   - **Instant Lecture Anchoring & Guard:** Snapshots all open windows via `EnumWindows` on activation (< 50 ms) to lock onto the best active Physics/Chemistry/Biology lecture (`ActiveLectureContext`), uses a persistent single-STA COM UIA worker + `EVENT_SYSTEM_FOREGROUND` / `EVENT_OBJECT_SELECTION`, avoids accidentally closing a single-tab browser (`Alt+Left` when `tab_count <= 1`), guards Task Manager and Cross-App AI chats, and logs subject analytics (`study stats`).
   - **Multi-Layer Tamper-Proof Lock:** Hardens process termination DACL (`SetSecurityInfo`), blocks casual tray Quit / `WM_CLOSE` / `Alt+F4` (always preserving `WM_QUERYENDSESSION`/`WM_ENDSESSION` OS shutdowns), spawns **`friday-watchdog.exe`** (~0.3 MB RAM, 0% idle CPU, respawning `< 200 ms` with `--restore-study` on abnormal termination), and requires a 24-character verification challenge + 45-second mandatory cool-off (`emergency unlock`) to bypass early.
   - **Jafari Namaz Integration:** Offline solar ephemeris (Fajr 16°, Maghrib 4°, Isha 14°, Sunset-to-Fajr Midnight) with 5-minute pre-Azan alerts, automatic Study Mode pause (`>= 45m` afternoon Dhuhr lunch break), hydration reminders (`set water interval`), and **`"I am back"`** resume.
8. **Universal Media Controls, Code Auditing, Crash Telemetry & DSP Video Editing (`src/media_ctrl.rs`, `src/code_assist.rs`, `src/video_editor.rs`)**
   - SMTC + Core Audio volume/seek + anime `skip intro` / `skip op` / `next episode` via UIA + OCR click locator.
   - Tree-sitter AST flaw detector + linter orchestration; `rustfft` beat onset + hysteresis silence removal -> FFmpeg; persistent panic hook writing `%LOCALAPPDATA%\FRIDAY\crash.log`.

---

## Quick Start (Windows PowerShell)

```powershell
# 1. Run unit & integration tests
cargo test

# 2. Build size-optimized standalone binaries (friday.exe + friday-watchdog.exe)
cargo build --release

# 3. Download offline Piper Irish female voice (~84 MB)
powershell -ExecutionPolicy Bypass -File .\scripts\download_irish_voice.ps1

# 4. (Optional, ~85 MB) Download compact static FFmpeg/FFprobe for video editing
powershell -ExecutionPolicy Bypass -File .\scripts\download_ffmpeg.ps1

# 5. Launch F.R.I.D.A.Y.
.\target\release\friday.exe
```

---

## Hotkeys & Example Commands

* **`Alt + Space`**: Open / toggle interactive command bar (`Up`/`Down`/`Tab`/`Enter`, `Esc` collapses drawer/palette).
* **`Alt + Shift + G`**: Toggle **Game / Focus Lock** (transparent click-through orb, hover disabled).
* **`Ctrl + Space`**: Instant TTS barge-in + toggle WASAPI 16 kHz offline voice input.
* **`Alt + Shift + S`**: Capture-excluded multi-layer screen read (UIA + DXGI OCR + math layout) -> clipboard & drawer.
* **`Alt + Shift + E`**: Diagnose clipboard/screen traceback & run Tree-sitter AST code audit.
* **`Alt + Shift + N`**: Toggle numbered UIAutomation click overlay (`click <N>`).

### Example Prompts
* **NEET Study Mode & Namaz:** `enable study mode`, `lock in`, `study stats`, `this is my lecture`, `set study schedule 8am to 6am`, `set water interval 45`, `set default browser zen`, `set location lucknow`, `namaz times`, `I am back`, `emergency unlock`
* **Conversational & STEM (`solve` + AI Mode):** `yo`, `vibe check`, `solve 6+7`, `solve screen`, `ask ai mode derive lenz law`, `<question> --ai`, `solve x^2 - 5x + 6 = 0`, `kinematics u=0 a=5 t=4`, `bohr Z=1 n=2`, `faraday I=2 A t=965 s eq=31.75`, `ph 0.01 M HCl`
* **ArtCraft & Fast OS Search:** `create a formatted word doc about the values of log`, `make a presentation on ray optics`, `create a spreadsheet on values of log`, `create a pdf about thermodynamics`, `find word notes`, `find inside photosynthesis`, `import lecture.mp4 into filmcraft`
* **Private Search & Image Intel:** `search rust memory safety`, `private search thermodynamics second law`, `analyze clipboard image`, `reverse search screen`
* **Media, Voice & System:** `?`, `skip intro`, `go to 14:25`, `pause talking`, `resume talking`, `next sentence`, `stop talking`, `voice status`, `voice test`, `game mode`, `health`, `trim ram`, `quit`
