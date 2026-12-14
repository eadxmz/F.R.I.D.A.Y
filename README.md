# F.R.I.D.A.Y. — 100% Local Algorithmic Windows Assistant

Ultra-lightweight (**< 25 MB idle RAM**, **0.0% idle CPU**, **< 250 MB typical total footprint**, strictly **< 1.5 GB** budget) native Rust Windows desktop assistant built for low-spec hardware using **pure software algorithms** — strictly zero cloud APIs, zero LLMs, and zero neural chat models.

---

## Architecture Highlights

1. **Direct2D + DirectWrite + DirectComposition 3-State Collapsible Orb HUD (`src/hud.rs`)**
   - **Crisp `Cascadia Code` Typography & Per-Monitor DPI v2:** Compact 10.5–13.5 px UI layout with hardware-accelerated DirectComposition and automatic WARP / `UpdateLayeredWindow` fallback for low-spec GPUs.
   - **Three Predictable States (0% Idle CPU):**
     - **State 1 — Collapsed Round Orb:** Sleek 42x42 px draggable floating orb (persists screen coordinates in SQLite).
     - **State 2 — Hover Pill:** Hovering directly on the orb expands into a compact status/quick-action pill (350 ms grace collapse on pointer leave).
     - **State 3 — Command Palette & Scrollable Result Drawer:** Clicking the orb/bar or pressing `Alt + Space` focuses immediately (clears `WS_EX_NOACTIVATE`), shows top 6 fuzzy autocomplete matches with extracted Windows icons, renders inline hover tooltips safely **below** the chip strip without overlapping input, and expands a scrollable result drawer for outputs.
   - **Game / Focus Lock (`Alt + Shift + G`):** Locks F.R.I.D.A.Y. into a ~30% opacity click-through ghost orb (`WS_EX_TRANSPARENT` + `HTTRANSPARENT`) so mouse sweeps never pop open the palette while gaming or watching fullscreen video.
2. **Offline Irish Female Voice & WASAPI Mic Privacy Guard (`src/voice.rs`)**
   - **Realistic Offline Irish Female TTS:** Streams raw PCM (`--output-raw`) from **Piper (`en_GB-jenny_dioco-medium.onnx`)** directly to **WASAPI** (resolved relative to `friday.exe` or `%LOCALAPPDATA%\FRIDAY\models\piper`, zero temp `.wav` locking), with built-in one-click installer (`setup voice`) and strict female-only OneCore fallback (never falls back to male voices like Microsoft David).
   - **Clean Announcements:** Human-readable app display names (`Opening Zen.`) and full Windows path sanitizer — raw `.lnk` paths and extensions are never read aloud.
   - **WASAPI 16 kHz Capture + Windows Privacy Detection:** Inspects Windows Microphone ConsentStore (`HKCU`/`HKLM`) and WASAPI access errors; if blocked, shows a clear drawer prompt with a one-click **`Enable Microphone`** button (`ms-settings:privacy-microphone`) and live **`Retry Mic`** check instead of entering a fake listening state.
3. **Universal Video, Media & Anime Playback Controls (`src/media_ctrl.rs`)**
   - **Transport & Volume:** Windows SMTC + Core Audio (`IAudioEndpointVolume`) + key fallback for `play`, `pause`, `unpause`, `mute`, `unmute`, `volume 40`, `volume up/down`.
   - **Relative & Exact Seeking:** `forward 15s`, `rewind 1 minute`, `go to 14:25`, `jump to 1:02:10`, `seek to 4 minutes 30 seconds` across SMTC timelines, UIAutomation seek sliders, VLC (`Ctrl+T`), and web video players.
   - **Anime & Streaming Skip:** `skip intro`, `skip op`, `skip outro`, `skip ed`, `next episode` via UIAutomation button scan -> DXGI + offline `Windows.Media.Ocr` bounding-box click locator -> configurable `+85s` anime OP fallback.
4. **ArtCraft Creative Suite Integration (`src/artcraft.rs`)**
   - Auto-discovers installed ArtCraft applications (`DeckCraft`, `FilmCraft`, `GridCraft`, `PdfCraft`, `PhotoCraft`, `WordCraft`, plus `artcraft-launcher.exe`) and exposes clean aliases + file-extension routing (`open video.mp4 in filmcraft`, `open notes.pdf in pdfcraft`) and verified `*-cli.exe` subcommand dispatch (`artcraft status`, `pdfcraft info ...`, `filmcraft inspect ...`).
5. **Deterministic NLU & Passive Self-Learning (`src/nlu.rs`, `src/observer.rs`, `src/coach.rs`)**
   - Damerau-Levenshtein + trigram fuzzy matching, synonym normalization, pronoun resolution, and compound multi-clause execution (`open vscode and snap it left then open github.com on the right`).
   - Event-driven `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)` observer mining co-occurring/Markov workflows and promoting typo aliases silently after 2 confirmations.
6. **Ephemeral Private Search (`src/private_search.rs`)**
   - Zero-cookie, zero-cache, no-referer WinHTTP queries to DuckDuckGo HTML, Wikipedia REST, Wiktionary, MDN, docs.rs, or optional self-hosted SearXNG, summarized in volatile RAM via Readability + TF-IDF + TextRank with tracking params stripped.
7. **Symbolic STEM Solver, Tree-sitter AST Code Assistant & DSP Video Editor (`src/solver.rs`, `src/code_assist.rs`, `src/video_editor.rs`)**
   - Pure-Rust symbolic math/CAS/chemistry/unit solver with step-by-step derivations + BM25/FTS5/Zstd vault + SM-2 quizzes.
   - Tree-sitter AST flaw auditing (Rust, Python, C/C++, JS/TS) + local linter orchestration (`cargo clippy`, `ruff`, `mypy`, `tsc`, `clang-tidy`).
   - Rust hysteresis RMS silence removal + `rustfft` spectral-flux beat onset compiler for declarative FFmpeg `filter_complex` graphs (`16:9`/`9:16`/`1:1`, LUT grading, `loudnorm`, sidechain ducking, `.ass` captions).

---

## Quick Start (Windows PowerShell)

```powershell
# 1. Run unit tests & verify workspace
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

You can also run `python setup_repo.py --test --build` (plus `--download-voice` / `--download-ffmpeg`).

---

## Hotkeys & Example Commands

* **`Alt + Space`**: Open / toggle interactive command bar (`Up`/`Down`/`Tab`/`Enter`, `Esc` collapses drawer/palette).
* **`Alt + Shift + G`**: Toggle **Game / Focus Lock** (transparent click-through orb, hover disabled).
* **`Ctrl + Space`**: Instant TTS barge-in + toggle WASAPI 16 kHz offline voice input (or Windows Mic Privacy prompt if denied).
* **`Alt + Shift + S`**: Zero-copy DXGI screen capture -> offline WinRT OCR -> clipboard & drawer.
* **`Alt + Shift + E`**: Diagnose clipboard/screen traceback & run Tree-sitter AST code audit.
* **`Alt + Shift + N`**: Toggle numbered UIAutomation click overlay (`click <N>`).

### Example Prompts
* **Apps, URLs & Layouts:** `open vscode and snap it left then open github.com on the right`, `open powershell as admin`, `zen`
* **Media & Anime:** `pause`, `unpause`, `mute`, `volume 40`, `forward 15s`, `go to 14:25`, `skip intro`, `skip outro`, `next episode`
* **ArtCraft Suite:** `artcraft status`, `open clip.mp4 in filmcraft`, `open notes.pdf in pdfcraft`, `pdfcraft info notes.pdf`
* **Voice & System:** `voice status`, `voice test`, `setup voice`, `game mode`, `health`, `trim ram`, `quit`
* **Passive & Natural Teaching:** `whenever I say morning, open chrome and spotify`, `suggest`, `learned`, `forget morning`
* **Private Search (Zero History):** `search rust async runtime design`, `docs.rs rusqlite`, `mdn fetch`, `define heuristic`, `set searxng http://localhost:8080`
* **Symbolic Math & STEM:** `solve x^2 - 5x + 6 = 0`, `solve 2x + y = 5, x - y = 1`, `diff x^3 + sin(2x)`, `integrate x^2 from 0 to 3`, `balance Fe + O2 -> Fe2O3`, `molar mass Ca(OH)2`, `convert 108 km/h to m/s`, `stats 10, 14, 18, 22`
* **Code & Video:** `analyze code`, `analyze code src/main.rs`, `plan edit clip.mp4: cut silence, sync to track.mp3, vertical 9:16, cinematic lut, normalize audio`
* **Study Vault & QoL:** `study mode`, `dev mode`, `start pomodoro physics`, `remind me in 25m to check build`, `import notes C:\notes\physics.md`, `quiz`, `note check clippy warnings`, `find file report`
