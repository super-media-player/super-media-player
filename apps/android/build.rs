fn main() {
    println!("cargo:rerun-if-changed=ui");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        slint_build::compile("ui/app.slint").expect("ui/app.slint");
    }
}
