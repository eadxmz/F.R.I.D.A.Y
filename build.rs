use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn find_msvc_rc() -> Option<PathBuf> {
    for candidate in ["rc.exe", "rc", "llvm-rc.exe", "llvm-rc"] {
        if Command::new(candidate).arg("/?").output().is_ok() {
            return Some(PathBuf::from(candidate));
        }
    }
    let kits = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if let Ok(entries) = std::fs::read_dir(kits) {
        let mut versions: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|x| x.path()))
            .filter(|p| p.is_dir())
            .collect();
        versions.sort();
        versions.reverse();
        for v in versions {
            let p = v.join("x64").join("rc.exe");
            if p.exists() {
                return Some(p);
            }
        }
    }
    None
}

fn main() {
    println!("cargo:rerun-if-changed=assets/friday.rc");
    println!("cargo:rerun-if-changed=assets/friday.ico");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("missing OUT_DIR"));
    let rc_path = Path::new("assets").join("friday.rc");
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    if target_env == "gnu" {
        let obj = out_dir.join("friday_res.o");
        let windres = ["windres.exe", "x86_64-w64-mingw32-windres.exe", "windres"]
            .into_iter()
            .find(|exe| Command::new(exe).arg("--version").output().is_ok());

        if let Some(exe) = windres {
            let status = Command::new(exe)
                .args([
                    "-i",
                    rc_path.to_str().unwrap(),
                    "-o",
                    obj.to_str().unwrap(),
                    "-O",
                    "coff",
                ])
                .status();
            if status.map(|s| s.success()).unwrap_or(false) && obj.exists() {
                println!("cargo:rustc-link-arg-bins={}", obj.display());
            }
        }
    } else if target_env == "msvc" {
        if let Some(rc_exe) = find_msvc_rc() {
            let res = out_dir.join("friday.res");
            let status = Command::new(rc_exe)
                .args([
                    "/nologo",
                    "/fo",
                    res.to_str().unwrap(),
                    rc_path.to_str().unwrap(),
                ])
                .status();
            if status.map(|s| s.success()).unwrap_or(false) && res.exists() {
                println!("cargo:rustc-link-arg-bins={}", res.display());
            }
        }
    }
}
