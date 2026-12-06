fn main() {
    println!("cargo:rerun-if-changed=icon.ico");
    println!("cargo:rerun-if-changed=assets/tray-light.ico");
    println!("cargo:rerun-if-changed=build.rs");
    let mut res = winresource::WindowsResource::new();
    res.set_icon("icon.ico");
    res.set_icon_with_id("assets/tray-light.ico", "2");
    res.set("ProductName", "Spectrum3K");
    res.set("FileDescription", "Spectrum3K taskbar spectrum visualizer");
    res.compile().expect("Failed to compile Windows resources");
}
