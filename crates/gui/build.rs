//! Embeds the app icon (`assets/brand/marsa.rc`, which names `marsa.ico`) in
//! the Windows binaries, so Explorer and the taskbar show it. On other
//! targets `embed_resource` reports `NotWindows` and does nothing.

fn main() {
    println!("cargo:rerun-if-changed=assets/brand/marsa.rc");
    println!("cargo:rerun-if-changed=assets/brand/marsa.ico");
    // Required, not optional: a Windows build without a resource compiler
    // would ship without its icon, so it fails here instead.
    if let Err(error) =
        embed_resource::compile("assets/brand/marsa.rc", embed_resource::NONE).manifest_required()
    {
        panic!("cannot embed the app icon: {error}");
    }
}
