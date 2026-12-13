//! Embeds the app icon in the Windows .exe, so Explorer, the taskbar and
//! desktop shortcuts show it. (The window icon is set separately at runtime.)
//! The icon is drawn by `src/icon.rs`, shared with the app.

#[allow(dead_code)]
#[path = "src/icon.rs"]
mod icon;

fn main() {
    println!("cargo:rerun-if-changed=src/icon.rs");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out_dir = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let ico = out_dir.join("app.ico");
    std::fs::write(&ico, icon::ico_bytes()).expect("write app.ico");
    let mut res = winresource::WindowsResource::new();
    res.set_icon(ico.to_str().expect("UTF-8 OUT_DIR"))
        .set("FileDescription", "Project Tracker")
        .set("ProductName", "Project Tracker");
    // A missing resource compiler shouldn't stop the build; the app still
    // works, the .exe just has the default icon.
    if let Err(e) = res.compile() {
        println!("cargo:warning=Could not embed the app icon: {e}");
    }
}
