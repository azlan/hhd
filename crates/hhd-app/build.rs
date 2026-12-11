fn main() {
    // Embed hhd.ico so Explorer/taskbar show the app icon.
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("hhd.ico");
        if let Err(e) = res.compile() {
            println!("cargo:warning=icon embed failed: {e}");
        }
    }
    println!("cargo:rerun-if-changed=hhd.ico");
    println!("cargo:rerun-if-changed=build.rs");
}
