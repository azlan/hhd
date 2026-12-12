fn main() {
    // Embed hhd.ico so Explorer/taskbar show the app icon, plus a
    // manifest: Common-Controls v6 (without it the loader falls back
    // to comctl32 5.82, whose combo dropdown mis-sizes under
    // per-monitor DPI) and PerMonitorV2 DPI awareness declaration.
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("hhd.ico");
        res.set_manifest_file("hhd-win32.manifest");
        if let Err(e) = res.compile() {
            println!("cargo:warning=icon/manifest embed failed: {e}");
        }
    }
    println!("cargo:rerun-if-changed=hhd.ico");
    println!("cargo:rerun-if-changed=hhd-win32.manifest");
    println!("cargo:rerun-if-changed=build.rs");
}
