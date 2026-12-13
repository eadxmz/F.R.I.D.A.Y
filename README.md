# F.R.I.D.A.Y. — 100% Local Algorithmic Windows Assistant

Ultra-lightweight (**< 25 MB idle RAM**, **0.0% idle CPU**, **< 250 MB typical total footprint**) native Rust Windows desktop assistant built for low-spec hardware using **pure software algorithms** — strictly zero cloud APIs, zero LLMs, and zero neural chat models.

---

## Architecture Highlights

1. **Modern Direct2D + DirectWrite + DirectComposition HUD (`src/hud.rs`)**
   - Per-monitor DPI v2 scaling, frosted dark surface with true per-pixel alpha, and automatic WARP / `UpdateLayeredWindow` fallback for older GPUs.
   - Strictly event-driven rendering (`AddClipboardFormatListener`, zero idle timers) with smooth ease-out open/expand animations, live fuzzy autocomplete dropdown (top 6 ranked matches with extracted Windows app icons), scrollable rich result drawer, inline hover tooltips, and DirectWrite text editing.
2. **Offline Irish Voice + Real WASAPI Mic Capture (`src/voice.rs`)**
   - **TTS:** Dedicated interruptible actor thread streaming **Piper (`en_GB-jenny_dioco-medium.onnx`)** `--output-raw` PCM directly to **WASAPI** (zero temp `.wav` files) with WinRT `en-IE`/`en-GB` OneCore fallback.
   - **STT & Barge-In:** Kernel-event-driven **WASAPI 16 kHz mono capture** gated by RMS + zero-crossing-rate VAD, instant TTS barge-in, MFCC wake-frame matching, and zero-MB **Windows SAPI 5.4** offline command-grammar + dictation recognition (plus optional `--features local-whisper`).
3. **Deterministic NLU & Passive Self-Learning (`src/nlu.rs`, `src/observer.rs`, `src/coach.rs`)**
   - Damerau-Levenshtein + trigram fuzzy matching, synonym normalization, pronoun resolution, and compound multi-clause execution (`open vscode and snap it left then open github.com on the right`).
   - Event-driven `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)` observer (0% polling CPU) mining co-occurring/Markov workflows and silently learning typo aliases after 2 confirmations.
   - Natural teaching: `whenever I say morning, open chrome and spotify` (or `teach work -> open code; open github.com`).
4. **Ephemeral Private Search (`src/private_search.rs`)**
   - Zero-cookie, zero-cache, no-referer **WinHTTP** queries to DuckDuckGo HTML, Wikipedia REST, Wiktionary, MDN, docs.rs, or optional self-hosted SearXNG.
   - Volatile-RAM Readability extractor + **TF-IDF + TextRank** extractive summarizer that strips tracking params (`utm_*`, `fbclid`, `gclid`) and wipes buffers on drop — leaving zero browser or SQLite history.
5. **Symbolic STEM & Academic Solver (`src/solver.rs`, `src/coach.rs`)**
   - Linear, quadratic (real/complex), 2x2 systems, Newton-Raphson transcendental root finder, symbolic derivatives, definite/polynomial integrals, matrix `det`/`inv`/`dot`/`cross`/`norm`, statistics, full 118-element molar mass & exact rational chemical equation balancing, physical constants, and unit conversions with step-by-step derivations.
   - BM25 + SQLite FTS5 + Zstd compressed Knowledge Vault supporting `.md`/`.txt`/text `.pdf` imports (`import notes <path>`), SM-2 spaced repetition (`quiz`), Pomodoro timer, reminders, markdown notes, and local file search.
6. **Tree-sitter Algorithmic Code Assistant (`src/code_assist.rs`)**
   - Parses **Rust, Python, C, C++, JavaScript, TypeScript** into ASTs in milliseconds to detect `.unwrap()` hazards, `Mutex` lock-across-await/blocking deadlocks, raw pointer derefs, SQL/shell injection taint, off-by-one `<= len()`, resource/handle leaks, shadowed variables, unreachable code, unbounded recursion, and high cyclomatic complexity — plus orchestrates `cargo clippy`, `ruff`, `mypy`, `tsc`, and `clang-tidy`.
7. **Autonomous DSP Video Editor (`src/video_editor.rs`)**
   - Pure-Rust hysteresis RMS silence removal + `rustfft` spectral-flux beat onset & BPM detection compiled into declarative FFmpeg `filter_complex` graphs (`16:9`/`9:16`/`1:1` reframing with optional blur-fill, `.cube` or preset LUT grading, `loudnorm`, sidechain voice ducking, kinetic `.ass` captions, `nvenc`/`qsv`/`amf` probe) with JSON plan preview and live HUD progress/ETA.

---

## Quick Start (Windows PowerShell)

```powershell
# 1. Run unit tests & verify workspace
cargo test

# 2. Build size-optimized standalone binary (~4–7 MB)
cargo build --release

# 3. (Optional, ~84 MB) Download offline Piper Irish female voice
powershell -ExecutionPolicy Bypass -File .\scripts\download_irish_voice.ps1

# 4. (Optional, ~85 MB) Download compact static FFmpeg/FFprobe for video editing
powershell -ExecutionPolicy Bypass -File .\scripts\download_ffmpeg.ps1

# 5. Launch F.R.I.D.A.Y.
.\target\release\friday.exe
```

You can also run `python setup_repo.py --test --build` (plus `--download-voice` / `--download-ffmpeg`).

---

## Hotkeys & Example Commands

* **`Alt + Space`**: Open / toggle interactive command bar (`Up`/`Down`/`Tab`/`Enter`, `Esc` dismisses drawer/palette).
* **`Ctrl + Space`**: Instant TTS barge-in + toggle WASAPI 16 kHz offline voice input.
* **`Alt + Shift + S`**: Zero-copy DXGI screen capture -> offline WinRT OCR -> clipboard & drawer.
* **`Alt + Shift + E`**: Diagnose clipboard/screen traceback & run Tree-sitter AST code audit.
* **`Alt + Shift + N`**: Toggle numbered UIAutomation click overlay (`click <N>`).

### Example Prompts
* **Apps, URLs & Multi-Step Layouts:** `open vscode and snap it left then open github.com on the right`, `open powershell as admin`
* **Passive & Natural Teaching:** `whenever I say morning, open chrome and spotify`, `suggest`, `learned`, `forget morning`
* **Private Search (Zero History):** `search rust async runtime design`, `docs.rs rusqlite`, `mdn fetch`, `define heuristic`, `set searxng http://localhost:8080`
* **Symbolic Math & STEM:** `solve x^2 - 5x + 6 = 0`, `solve 2x + y = 5, x - y = 1`, `diff x^3 + sin(2x)`, `integrate x^2 from 0 to 3`, `balance Fe + O2 -> Fe2O3`, `molar mass Ca(OH)2`, `convert 108 km/h to m/s`, `stats 10, 14, 18, 22`
* **Code Audit:** `analyze code`, `analyze code src/main.rs`
* **Autonomous Video Editing:** `plan edit clip.mp4: cut silence, sync to track.mp3, vertical 9:16, cinematic lut, normalize audio` or `edit clip.mp4: cut silence, 9:16 blur, warm lut`
* **Study Vault & QoL:** `study mode`, `dev mode`, `start pomodoro physics`, `remind me in 25m to check build`, `import notes C:\notes\physics.md`, `quiz`, `note check clippy warnings`, `find file report`, `voice status`, `voice test`, `health`, `trim ram`, `volume 40`, `mute`, `play`
