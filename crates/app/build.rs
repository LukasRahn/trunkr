//! The Windows exe's icon and version info: what Explorer, the taskbar, Task Manager and the
//! installer's shortcuts show (Electron's exe gets both from electron-builder). From
//! `resources/manifold.ico` and this crate's version, which the release workflow sets. Also
//! `cfg(page)`, where the browser pane has a page.

use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=resources/manifold.ico");
    // `cfg(page)`: the browser pane has a page here (#487): WebView2, WKWebView, or WebKitGTK
    // with the `webkit` feature.
    println!("cargo::rustc-check-cfg=cfg(page)");
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let webkit = std::env::var_os("CARGO_FEATURE_WEBKIT").is_some();
    if os == "windows" || os == "macos" || (os == "linux" && webkit) {
        println!("cargo:rustc-cfg=page");
    }
    if os != "windows" {
        return;
    }
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let mut parts = version.split(['.', '-', '+']).map(|p| p.parse::<u16>().unwrap_or(0));
    let mut next = || parts.next().unwrap_or(0);
    let (major, minor, patch) = (next(), next(), next());
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    // A resource script's strings take `\` as an escape.
    let icon = Path::new(&dir).join("resources").join("manifold.ico");
    let icon = icon.to_string_lossy().replace('\\', "\\\\");
    let rc = format!(
        r#"1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "FileDescription", "Manifold"
      VALUE "FileVersion", "{version}"
      VALUE "ProductName", "Manifold"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    );
    let out = std::env::var("OUT_DIR").unwrap_or_default();
    let script = Path::new(&out).join("manifold.rc");
    std::fs::write(&script, rc).expect("write the resource script");
    embed_resource::compile(&script, embed_resource::NONE)
        .manifest_optional()
        .expect("compile the exe's icon and version info");
}
