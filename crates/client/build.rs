//! Embed the game icon and version info into the Windows .exe.

fn main() {
    println!("cargo:rerun-if-changed=icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("icon.ico");
        res.set("ProductName", "磚河 TileRiver");
        res.set("FileDescription", "磚河 TileRiver");
        res.compile().expect("failed to embed the Windows icon");
    }
}
