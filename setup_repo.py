#!/usr/bin/env python3
"""Bootstrap and verification helper for F.R.I.D.A.Y. (Local Algorithmic Windows Assistant)."""

import argparse
import os
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent


def run(cmd: list[str], cwd: Path = ROOT) -> int:
    print(f"[F.R.I.D.A.Y.] $ {' '.join(cmd)}")
    proc = subprocess.run(cmd, cwd=str(cwd))
    return proc.returncode


def ensure_dirs() -> None:
    for rel in ("assets", "models/piper", "tools/ffmpeg", "scripts"):
        (ROOT / rel).mkdir(parents=True, exist_ok=True)


def disk_footprint_mb() -> float:
    total = 0
    for folder in ("target/release/friday.exe", "assets", "models", "tools"):
        p = ROOT / folder
        if p.is_file():
            total += p.stat().st_size
        elif p.is_dir():
            for child in p.rglob("*"):
                if child.is_file():
                    total += child.stat().st_size
    return total / (1024 * 1024)


def main() -> int:
    parser = argparse.ArgumentParser(description="Setup and verify F.R.I.D.A.Y. workspace")
    parser.add_argument("--download-voice", action="store_true", help="Download offline Piper Irish female voice (~84 MB)")
    parser.add_argument("--download-ffmpeg", action="store_true", help="Download compact static FFmpeg/FFprobe (~85 MB)")
    parser.add_argument("--download-whisper", action="store_true", help="Download optional Whisper tiny.en q5_1 (~31 MB)")
    parser.add_argument("--test", action="store_true", help="Run unit tests via cargo test")
    parser.add_argument("--build", action="store_true", help="Build size-optimized release binary")
    args = parser.parse_args()

    ensure_dirs()
    if shutil.which("cargo") is None:
        print("Error: Rust cargo toolchain not found in PATH.", file=sys.stderr)
        return 1

    if args.download_voice:
        rc = run(["powershell", "-ExecutionPolicy", "Bypass", "-File", str(ROOT / "scripts" / "download_irish_voice.ps1")])
        if rc != 0:
            return rc

    if args.download_ffmpeg:
        rc = run(["powershell", "-ExecutionPolicy", "Bypass", "-File", str(ROOT / "scripts" / "download_ffmpeg.ps1")])
        if rc != 0:
            return rc

    if args.download_whisper:
        rc = run(["powershell", "-ExecutionPolicy", "Bypass", "-File", str(ROOT / "scripts" / "download_whisper_model.ps1")])
        if rc != 0:
            return rc

    if args.test or (not args.build and not args.download_voice and not args.download_ffmpeg):
        rc = run(["cargo", "test"])
        if rc != 0:
            return rc

    if args.build:
        rc = run(["cargo", "build", "--release"])
        if rc != 0:
            return rc

    mb = disk_footprint_mb()
    print(f"[F.R.I.D.A.Y.] Runtime + asset disk footprint: {mb:.2f} MB (budget < 1536 MB, target < 250 MB)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
