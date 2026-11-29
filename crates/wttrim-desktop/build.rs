fn main() {
    println!("cargo:rerun-if-changed=../../assets/icon/worktreetrim.rc");
    println!("cargo:rerun-if-changed=../../assets/icon/worktreetrim.ico");
    // Explorer, the taskbar and Alt-Tab read the executable's icon resource.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("../../assets/icon/worktreetrim.rc", embed_resource::NONE)
            .manifest_optional()
            .expect("embed Windows icon resource");
    }
}
