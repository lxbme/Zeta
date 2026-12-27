fn main() {
    println!("cargo:rustc-check-cfg=cfg(has_payload)");
    println!("cargo:rerun-if-env-changed=ZETA_SETUP_PAYLOAD");
    if let Some(path) = std::env::var_os("ZETA_SETUP_PAYLOAD") {
        println!("cargo:rustc-cfg=has_payload");
        println!(
            "cargo:rerun-if-changed={}",
            std::path::Path::new(&path).display()
        );
    }
    slint_build::compile("ui/main.slint").expect("compile Slint installer UI");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        println!("cargo:rerun-if-changed=setup.rc");
        println!("cargo:rerun-if-changed=setup.manifest");
        println!("cargo:rerun-if-changed=../../brand/launcher/desktop/dark/zeta-dark.ico");
        embed_resource::compile("setup.rc", embed_resource::NONE)
            .manifest_required()
            .expect("embed Zeta application icon");
    }
}
