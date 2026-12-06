fn main() {
    println!("cargo:rerun-if-changed=csrc/rime_shim.c");
    println!("cargo:rerun-if-changed=csrc/rime_shim.h");

    let mut build = cc::Build::new();
    build.file("csrc/rime_shim.c").include("csrc");

    if let Ok(lib) = pkg_config::Config::new().probe("rime") {
        for inc in lib.include_paths {
            build.include(inc);
        }
    } else {
        println!("cargo:rustc-link-lib=rime");
    }

    build.compile("zeta_rime_shim");
}
