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
5. **Typo-Proof Multi-Clause NLU, Stateful Chat & Parallel BM25 Search (`src/nlu.rs`, `src/chat.rs`, `src/private_search.rs`)**
   - **4-Stage Typo & Multi-Clause Pipeline (`src/nlu.rs`):** Collapses elongated noise (`"wasssup"` -> `"wassup"`), recovers QWERTY keyboard-adjacency & transposition typos (`"wassdup"`, `"opn zen"`, `"stduy mdoe"`, `"hwo r u"`) without corrupting ordinary English or hyphenated plugin IDs, and splits compound sentences (`"first ... then ... and also ..."`) into sequential executable actions.
   - **Always-On Conversational Engine (`src/chat.rs`):** Tracks up to 10 recent turns in RAM (`ConversationTurn` memory + `Sentiment` detection) alongside greetings, casual banter (`yo`, `bet`, `no cap`, `fr`, `vibe check`, `am i cooked`), jokes, and contextual open-ended replies so every sentence receives an intelligent response or optional AI Mode escalation chip.
   - **Parallel Ephemeral Private Search (`src/private_search.rs`):** Queries Wikipedia REST + Search API, DuckDuckGo Instant JSON / Lite / HTML, StackExchange, Brave HTML, and optional SearXNG concurrently via zero-cookie WinHTTP (`WinHttpSetTimeouts` 2.5s, automatic gzip/deflate decompression, anti-bot filtering), ranking full sentences with **BM25 + exact-phrase boost** and domain-tagged clickable source cards.
6. **Composable Rhai/CLI Plugin Engine & Creative Multi-Theme Docs/Decks (`src/plugins.rs`, `src/themes.rs`, `src/doc_gen.rs`, `src/artcraft.rs`)**
   - **Hot-Reloadable Skill Composition (`%LOCALAPPDATA%\FRIDAY\plugins\`):** Runs sandboxed Rhai (`skill.rhai`, bounded ops) + optional CLI JSON hooks (`on_research`, `on_theme`, `on_media`, `on_layout`, `on_postprocess`) composable via `+` / `mix ... for ...`. Ships 5 built-in showcase skills: **`svg-mask-morph`** (compound OOXML `<a:custGeom>` silhouette cutout on Slide 1 named `!!mask_reveal`, scaling 10x on Slide 2 with `<p159:morph option="byObject"/>`), **`bento-grid-cards`**, **`cinematic-split-hero`**, **`neon-physics-theme`**, and **`wikimedia-visuals`**.
   - **Creative Subject-Matched Themes & Varied Archetypes (`src/themes.rs`, `src/doc_gen.rs`):** Replaces monochrome blue styling with 13 curated Academic/Formal/Informal palettes (`botanical-biology`, `obsidian-amber-physics`, `alchemist-teal-chemistry`, `swiss-editorial-math`, `warm-monograph`, Executive & Creative variants) featuring DOCX banner strips, 2-column formula snapshots, 3-card Bento Grids, 16:9 split visuals, Excel conditional color scales, and verified ArtCraft exports (`WordCraft`, `DeckCraft`, `GridCraft`, `PdfCraft`).
7. **Strict Default-Deny Study Mode, Active-Namaz Confirmation & Companion Watchdog (`src/study_guard.rs`, `src/bin/friday_watchdog.rs`, `src/namaz.rs`)**
   - **Strict Allowlist & Media/Google Policing:** Flips foreground classification to default-deny during Study Mode—blocks unapproved non-study websites, non-study media players (`vlc`, `spotify`, `mpv`, `cone`, etc.) while pausing active media via SMTC, and parses Google `?q=` queries to block unrelated searches (`"best anime 2026"`) while allowing study lookups (`"kirchhoff law"`).
   - **Active Post-Azan Namaz Grace Window (`namaz_status` SQLite tracking):** Detects when Study Mode starts inside an ongoing prayer window (`0..=75m` past Dhuhr, `0..=40m` past Fajr/Maghrib/Isha), reports exact elapsed minutes past Azan, and processes natural replies (`"I already ate food and offered namaz"`, `"going now"`).
   - **Multi-Layer Tamper-Proof Lock:** Hardens process termination DACL (`SetSecurityInfo`), blocks casual tray Quit / `WM_CLOSE` / `Alt+F4` (always preserving `WM_QUERYENDSESSION`/`WM_ENDSESSION` OS shutdowns), spawns `friday-watchdog.exe`, and enforces a 24-character + 45-second `emergency unlock` challenge.
8. **Astra-Style Autonomous Desktop Control Engine (`src/desktop_agent.rs`) & Media/Code Tooling**
   - **Observe -> Plan -> Policy Gate -> Execute -> Verify (`max_steps = 15`):** Combines instant Tier-1 OS/Win32 actions (`create folder`, `organize downloads`, `pin always on top`, `dark mode`/`light mode`, `switch to monitor N`, `take screenshot`) with Tier-2 UIAutomation (`Invoke`/`Toggle`/`SelectionItem`/`Value` + DXGI OCR fallback), mandatory `[Confirm Action]`/`[Cancel]` HUD gates for destructive actions, `< 50 ms` `Esc` / top-left-corner panic abort, and `.rhai` workflow recording (`save workflow as <name>` / `run workflow <name>`).
   - Universal media playback controls (`src/media_ctrl.rs`), Tree-sitter AST auditing (`src/code_assist.rs`), and FFmpeg/`rustfft` DSP video editing (`src/video_editor.rs`).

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
* **Plugins, Multi-Theme Decks & ArtCraft:** `list plugins`, `create plugin <name>`, `test plugin <name>`, `make a deck on Quantum Mechanics using svg-mask-morph + neon-physics-theme + bento-grid-cards`, `create a formatted word doc about the values of log`, `create a spreadsheet on values of log`, `find inside photosynthesis`
* **Autonomous Desktop Control & Policy Gate:** `create folder Notes`, `organize downloads`, `pin always on top`, `dark mode`, `switch to monitor 2`, `take screenshot`, `save workflow as Morning`, `run workflow Morning`
* **Private Search & Image Intel:** `search rust memory safety`, `private search thermodynamics second law`, `analyze clipboard image`, `reverse search screen`
* **Media, Voice & System:** `?`, `skip intro`, `go to 14:25`, `pause talking`, `resume talking`, `next sentence`, `stop talking`, `voice status`, `voice test`, `game mode`, `health`, `trim ram`, `quit`
