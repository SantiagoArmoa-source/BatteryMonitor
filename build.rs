#[path = "src/icon.rs"]
mod icon;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/icon.rs");
    println!("cargo:rerun-if-env-changed=WindowsSdkDir");
    println!("cargo:rerun-if-env-changed=WindowsSDKVersion");
    println!("cargo:rerun-if-env-changed=WindowsSdkVerBinPath");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    let ico_path = out_dir.join("app.ico");
    let rc_path = out_dir.join("app.rc");

    let ico_bytes = icon::build_app_ico(icon::ICO_SIZES);
    fs::write(&ico_path, ico_bytes).expect("failed to write app.ico");

    let (maj, min, pat) = parse_pkg_version();
    let ver_str = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| format!("{maj}.{min}.{pat}"));

    let rc_content = format!(
        r#"#pragma code_page(65001)

1 ICON "app.ico"

1 VERSIONINFO
FILEVERSION {maj},{min},{pat},0
PRODUCTVERSION {maj},{min},{pat},0
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "FileDescription", "Monitor de Baterías\0"
            VALUE "FileVersion", "{ver_str}\0"
            VALUE "InternalName", "battery-monitor\0"
            VALUE "OriginalFilename", "battery-monitor.exe\0"
            VALUE "ProductName", "Monitor de Baterías\0"
            VALUE "ProductVersion", "{ver_str}\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#
    );
    fs::write(&rc_path, rc_content).expect("failed to write app.rc");

    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_env == "gnu" {
        let res_obj = out_dir.join("app_res.o");
        compile_gnu_rc(&out_dir, &res_obj);
        println!(
            "cargo:rustc-link-arg-bin=battery-monitor={}",
            res_obj.display()
        );
    } else if target_env == "msvc" {
        let res_file = out_dir.join("app_res.res");
        compile_msvc_rc(&out_dir, &res_file);
        println!(
            "cargo:rustc-link-arg-bin=battery-monitor={}",
            res_file.display()
        );
    }
}

fn parse_pkg_version() -> (u16, u16, u16) {
    let raw = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "1.0.0".to_string());
    let mut parts = raw.split('.');
    let maj = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1);
    let min = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let pat = parts
        .next()
        .and_then(|s| s.split('-').next())
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    (maj, min, pat)
}

fn compile_gnu_rc(out_dir: &Path, res_obj: &Path) {
    let candidates = ["windres", "x86_64-w64-mingw32-windres", "llvm-windres"];
    for tool in candidates {
        let status = Command::new(tool)
            .current_dir(out_dir)
            .args([
                "--use-temp-file",
                "--codepage=65001",
                "-O",
                "coff",
                "-i",
                "app.rc",
                "-o",
                res_obj
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("app_res.o"),
            ])
            .status();

        match status {
            Ok(st) if st.success() => return,
            Ok(st) => {
                panic!("{tool} failed while compiling Windows resource (exit: {st})");
            }
            Err(_) => continue,
        }
    }
    panic!("No GNU Windows resource compiler (windres) found in PATH");
}

fn compile_msvc_rc(out_dir: &Path, res_file: &Path) {
    let out_name = res_file
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("app_res.res");
    let args = ["/nologo", "/c65001", "/fo", out_name, "app.rc"];

    for rc_bin in find_msvc_rc_candidates() {
        let status = Command::new(&rc_bin)
            .current_dir(out_dir)
            .args(args)
            .status();

        match status {
            Ok(st) if st.success() => return,
            Ok(st) => {
                panic!(
                    "{} failed while compiling Windows resource (exit: {st})",
                    rc_bin.display()
                );
            }
            Err(_) => continue,
        }
    }

    panic!(
        "No MSVC Windows resource compiler (rc.exe) found in PATH or Windows Kits; \
         cannot embed app icon and version metadata"
    );
}

fn find_msvc_rc_candidates() -> Vec<PathBuf> {
    let arch_dir = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86") => "x86",
        Ok("aarch64") => "arm64",
        _ => "x64",
    };

    let mut candidates = vec![PathBuf::from("rc.exe")];

    if let Some(bin_dir) = env::var_os("WindowsSdkVerBinPath").map(PathBuf::from) {
        candidates.push(bin_dir.join(arch_dir).join("rc.exe"));
        candidates.push(bin_dir.join("rc.exe"));
    }

    if let Some(sdk_dir) = env::var_os("WindowsSdkDir").map(PathBuf::from) {
        if let Some(ver) = env::var_os("WindowsSDKVersion") {
            let ver_str = ver.to_string_lossy();
            let ver_clean = ver_str.trim_matches(['\\', '/']);
            if !ver_clean.is_empty() {
                candidates.push(sdk_dir.join("bin").join(ver_clean).join(arch_dir).join("rc.exe"));
            }
        }
        candidates.push(sdk_dir.join("bin").join(arch_dir).join("rc.exe"));
    }

    for env_key in ["ProgramFiles(x86)", "ProgramFiles"] {
        let Some(pf) = env::var_os(env_key).map(PathBuf::from) else {
            continue;
        };

        let kit10_bin = pf.join("Windows Kits").join("10").join("bin");
        if let Ok(entries) = fs::read_dir(&kit10_bin) {
            let mut versions: Vec<(Vec<u32>, PathBuf)> = entries
                .filter_map(|e| e.ok())
                .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    let parsed: Vec<u32> = name
                        .split('.')
                        .map(|part| part.parse::<u32>().ok())
                        .collect::<Option<Vec<u32>>>()?;
                    Some((parsed, e.path()))
                })
                .collect();
            versions.sort_by(|a, b| b.0.cmp(&a.0));
            for (_, ver_dir) in versions {
                candidates.push(ver_dir.join(arch_dir).join("rc.exe"));
            }
        }
        candidates.push(kit10_bin.join(arch_dir).join("rc.exe"));
        candidates.push(
            pf.join("Windows Kits")
                .join("8.1")
                .join("bin")
                .join(arch_dir)
                .join("rc.exe"),
        );
    }

    candidates
}
