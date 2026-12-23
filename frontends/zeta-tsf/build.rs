fn main() {
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        println!("cargo:rerun-if-changed=zeta-tsf.rc");
        println!("cargo:rerun-if-changed=../../apps/zeta-gui/src-tauri/icons/icon.ico");
        embed_resource::compile_for_cdylib("zeta-tsf.rc", embed_resource::NONE)
            .manifest_required()
            .expect("failed to embed the Zeta input profile icon");
    }
}
