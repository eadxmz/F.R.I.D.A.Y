# F.R.I.D.A.Y. — 100% Local Algorithmic Windows Assistant

Ultra-lightweight (**< 25 MB idle RAM**, **0.0% idle CPU**, **< 250 MB typical total footprint**, strictly **< 1.5 GB** budget) native Rust Windows desktop assistant built for low-spec hardware using **pure software algorithms** — strictly zero cloud APIs, zero LLMs, and zero neural chat models.

---

## Architecture Highlights

1. **Direct2D + DirectWrite + DirectComposition 3-State Collapsible Orb HUD (`src/hud.rs`)**
   - **Custom Icon & Crisp `Cascadia Code` Typography (`assets/friday.ico`, `build.rs`):** Embedded multi-resolution app icon across taskbar, system tray, and window frame; Per-Monitor DPI v2 scaling with DirectComposition and automatic WARP / `UpdateLayeredWindow` fallback for low-spec GPUs.
   - **Flicker-Free 3-State Lifecycle (0% Idle CPU):**
     - **State 1 — Collapsed Round Orb:** Sleek 42x42 px draggable orb (coordinates persisted in SQLite).
     - **State 2 — Hover Pill:** 140 ms expand / 420 ms pointer-leave hysteresis prevents hover boundary flickering; tooltips render in a reserved lower status strip without shifting window geometry or overlapping input.
     - **State 3 — Command Palette & Scrollable Result Drawer:** Pressing `Alt + Space` or clicking focuses cleanly (clearing `WS_EX_NOACTIVATE`), clips input text before `Lock`, renders single-line `DWRITE_WORD_WRAPPING_NO_WRAP` category pills, displays live Study/Namaz badges, and includes Drawer **`Speak` / `Stop`**, **`Copy`**, and **`Clear`** buttons.
   - **Game / Focus Lock (`Alt + Shift + G`):** Locks F.R.I.D.A.Y. into a ~30% opacity click-through ghost orb (`WS_EX_TRANSPARENT` + `HTTRANSPARENT`).
2. **Offline Irish Female Voice, Spoken Normalizer & WASAPI Capture (`src/voice.rs`)**
   - **Streaming Irish Female TTS:** Streams raw PCM (`--output-raw`) from **Piper (`en_GB-jenny_dioco-medium.onnx`)** directly to **WASAPI** using pipelined sentence-chunked synthesis (`N+1` while playing `N`, zero hard truncation), plus `stop talking`, `pause talking`, `resume talking`, and `next sentence` controls. Strict female-only OneCore fallback (never male voices).
   - **Spoken Command Normalizer & Clean Speech:** Strips wake words/punctuation/fillers (`"Hey Friday, please solve six plus seven?"` -> `"solve 6 + 7"`, `"fourteen twenty five"` -> `"14:25"`), dynamically snaps grammar terms, and sanitizes paths/symbols (`"ArtCraft apps"`).
   - **WASAPI 16 kHz Capture + Mic Privacy Guard:** Checks Windows ConsentStore (`HKCU`/`HKLM`); if denied, displays a one-click **`Enable Microphone`** button (`ms-settings:privacy-microphone`) + **`Retry Mic`**.
3. **Multi-Layer Screen Reader & Capture Exclusion (`src/vision_ocr.rs`)**
   - Excludes F.R.I.D.A.Y. HUD windows from screen capture (`WDA_EXCLUDEFROMCAPTURE` + temporary HUD hide during captures) so OCR never reads F.R.I.D.A.Y. itself.
   - Combines **Layer 1 UIAutomation** (`TextPattern`/`ValuePattern`/`Name`), **Layer 2 DXGI + Preprocessing** (auto dark-mode inversion, contrast stretch, 2x bilinear upscale + offline `Windows.Media.Ocr`), and **Layer 3 Math Layout Reconstruction** (superscripts like `c^2` and subscripts).
4. **Supercharged `solve` Engine — Basic to NEET/JEE & On-Screen Solving (`src/solver.rs`, `src/coach.rs`)**
   - Strips leading command verbs (`solve 6+7` -> `13`, algebra, systems, calculus, units, matrices) and supports **`solve screen`** for on-screen MCQs and numericals (with automatic Private Research fallback for conceptual edge cases).
   - Built-in NEET/JEE formulas & calculators for Physics (kinematics, Bohr, lens/mirror, Coulomb, Carnot, Ohm's law, radioactive half-life) and Chemistry (matrix equation balancer, stoichiometry, Nernst, Faraday `96500 C/mol`, Henderson-Hasselbalch buffers, pH/pOH) + Zstd/BM25/FTS5 NCERT Chemistry & Biology vault.
5. **Conversational Engine, Upgraded Private Search & Image Intel (`src/chat.rs`, `src/private_search.rs`, `src/image_intel.rs`)**
   - **Conversational Engine (`src/chat.rs`):** Witty, stateful greetings, check-ins, jokes, follow-ups, and study-aware banter.
   - **Ephemeral Private Search (`src/private_search.rs`):** Normalizes casual/elongated queries (`"nahhhhh"` -> `"nah"`), searches zero-history WinHTTP endpoints (DuckDuckGo HTML/Instant JSON, Wikipedia, Wiktionary, StackExchange, MDN, docs.rs, Brave HTML, or custom SearXNG), and summarizes top pages in RAM via Readability + TF-IDF TextRank.
   - **Image Intel (`src/image_intel.rs`):** WIC & clipboard DIB analysis (palette quantization, `dHash`, luma, sharpness, EXIF hints, WinRT OCR) + clean visual/web reverse-lookup links.
6. **Millisecond Local OS Search & Verified ArtCraft CLI Orchestration (`src/fast_search.rs`, `src/artcraft.rs`)**
   - **`FastFileIndex`:** Memory-compact interned path arena across fixed drives and user libraries with live kernel `ReadDirectoryChangesW` updates (`find *.mp4 in Videos`, `find report in D:`).
   - **ArtCraft Suite:** Interactive capability templates plus verified CLI execution for **`wordcraft-cli.exe`** (`create a formatted word doc about ...` -> `convert`), **`deckcraft-cli.exe`** (`make a presentation on ...` -> `run --cmd-file`), **`filmcraft-cli.exe`** (`import <file> into filmcraft` -> `--save-as import`), **`gridcraft-cli.exe`**, **`photocraft-cli.exe`**, and **`pdfcraft-cli.exe`**.
7. **Autonomous NEET Study Mode & Shia Ithna Ashari (Jafari) Namaz Auto-Pause (`src/study_guard.rs`, `src/namaz.rs`)**
   - **Event-Driven Guardian (`0%` polling CPU):** Hooks `EVENT_SYSTEM_FOREGROUND` + `EVENT_OBJECT_NAMECHANGE` + browser UIA address/title inspection; anchors onto PW (`pw.live`) / study YouTube lectures, auto-closes/minimizes distractions (`Ctrl+W` + lecture focus), and allows Google Search (5m grace) and External AI tools (`Google AI Mode`, `Gemini`, `ChatGPT`, `Antigravity`, `Claude`, `Perplexity`, `Copilot`) ONLY for study/equation queries—issuing Strike 1 warning and Strike 2 auto-close on off-topic chats.
   - **Jafari Namaz Integration:** Offline solar ephemeris (Fajr 16°, Maghrib 4°, Isha 14°, Sunset-to-Fajr Midnight) with 5-minute pre-Azan alerts, automatic Study Mode pause (`>= 45m` afternoon Dhuhr lunch window), hydration/focus reminders, wrap-around daily schedules (`8am to 6am`), and **`"I am back"`** instant resume.
8. **Universal Media Controls, Code Auditing & DSP Video Editing (`src/media_ctrl.rs`, `src/code_assist.rs`, `src/video_editor.rs`)**
   - SMTC + Core Audio volume/seek + anime `skip intro` / `skip op` / `next episode` via UIA + OCR click locator.
   - Tree-sitter AST flaw detector (Rust, Python, C/C++, JS/TS) + local linter integration; `rustfft` beat onset + hysteresis silence removal -> FFmpeg `filter_complex` pipeline.

---

## Quick Start (Windows PowerShell)

```powershell
# 1. Run unit & integration tests
cargo test

# 2. Build size-optimized standalone binary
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
* **NEET Study Mode & Namaz:** `enable study mode`, `study status`, `set study schedule 8am to 6am`, `set location lucknow`, `namaz times`, `allow topic organic`, `I am back`, `disable study mode`
* **Conversational & STEM (`solve`):** `hey friday`, `solve 6+7`, `solve screen`, `solve x^2 - 5x + 6 = 0`, `kinematics u=0 a=5 t=4`, `bohr Z=1 n=2`, `faraday I=2 A t=965 s eq=31.75`, `ph 0.01 M HCl`, `limit (x^2 - 4)/(x - 2) as x->2`
* **ArtCraft & Fast OS Search:** `artcraft`, `create a formatted word doc about human physiology`, `make a presentation on ray optics`, `import lecture.mp4 from Videos into filmcraft`, `find *.mp4 in Videos`, `find notes on machine`
* **Private Search & Image Intel:** `search rust memory safety`, `private search thermodynamics second law`, `analyze clipboard image`, `reverse search screen`
* **Media, Voice & System:** `skip intro`, `go to 14:25`, `pause talking`, `resume talking`, `next sentence`, `stop talking`, `voice test`, `game mode`, `health`, `trim ram`, `quit`
