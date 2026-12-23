fn main() {
    println!("cargo::rerun-if-changed=packaging/windows/rimkey.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon_with_id("packaging/windows/rimkey.ico", "1")
            .set("FileDescription", "Rimkey")
            .set("ProductName", "Rimkey")
            .compile()
            .expect("the icon and version go into rimkey.exe");
    }
}
