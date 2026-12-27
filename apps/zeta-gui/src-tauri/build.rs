fn main() {
    if !tauri_build::is_dev() {
        println!("cargo:rerun-if-changed=../dist");
    }
    println!("cargo:rerun-if-changed=../../../brand/launcher/desktop/dark");
    println!("cargo:rerun-if-changed=../../../brand/launcher/tray");
    tauri_build::build()
}
