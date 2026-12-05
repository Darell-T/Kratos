//! Puts the app icon into the Windows executable. GPUI loads icon resource 1 for the window and taskbar, and Explorer
//! shows it on the file and the shortcut.

const RESOURCE: &str = "assets/app/mori.rc";

fn main() {
    println!("cargo::rerun-if-changed={RESOURCE}");
    println!("cargo::rerun-if-changed=assets/app/mori.ico");
    embed_resource::compile(RESOURCE, embed_resource::NONE)
        .manifest_optional()
        .expect("the icon resource compiles");
}
