fn main() {
    // Embed hhd.ico + the Common-Controls v6 / PerMonitorV2
    // manifest so Explorer/taskbar show the app icon and combo
    // dropdowns size correctly under per-monitor DPI. Gate on
    // the TARGET (not HOST cfg) so cross-compiling the Windows
    // build from Linux also embeds resources.
    println!("cargo:rerun-if-changed=hhd.ico");
    println!("cargo:rerun-if-changed=hhd-win32.manifest");
    println!("cargo:rerun-if-changed=build.rs");
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_env == "msvc" {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("hhd.ico");
        res.set_manifest_file("hhd-win32.manifest");
        if let Err(e) = res.compile() {
            println!("cargo:warning=icon/manifest embed failed: {e}");
        }
        return;
    }
    // gnu target: compile icon + manifest to a COFF object with
    // windres and link it in directly.
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    let esc = |p: &str| p.replace('\\', "\\\\");
    let ico = esc(&format!("{manifest_dir}/hhd.ico"));
    let man = esc(&format!("{manifest_dir}/hhd-win32.manifest"));
    let out_dir = match std::env::var("OUT_DIR") {
        Ok(d) => d,
        Err(_) => return,
    };
    let rc_path = format!("{out_dir}/hhd_win32.rc");
    let obj_path = format!("{out_dir}/hhd_win32_res.o");
    let rc = format!("1 ICON \"{ico}\"\n1 RT_MANIFEST \"{man}\"\n");
    if std::fs::write(&rc_path, rc).is_err() {
        println!("cargo:warning=icon/manifest embed failed: cannot write .rc");
        return;
    }
    let windres = std::env::var("RC")
        .ok()
        .filter(|p| !p.is_empty())
        .or_else(|| which("x86_64-w64-mingw32-windres"))
        .or_else(|| which("windres"));
    let Some(windres) = windres else {
        println!("cargo:warning=icon/manifest embed skipped: no windres found");
        return;
    };
    let ok = std::process::Command::new(&windres)
        .args(["-O", "coff", "-i", &rc_path, "-o", &obj_path])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok {
        println!("cargo:rustc-link-arg={obj_path}");
    } else {
        println!("cargo:warning=icon/manifest embed failed: windres failed");
    }
}

fn which(prog: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(prog))
        .find(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
}
