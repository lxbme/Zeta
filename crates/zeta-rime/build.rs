use std::path::{Path, PathBuf};

fn probe_c_snippet(name: &str, include_paths: &[PathBuf], src: &str) -> bool {
    let Some(out_dir) = std::env::var_os("OUT_DIR").map(PathBuf::from) else {
        return false;
    };
    let probe_dir = out_dir.join(format!("probe_{name}"));
    if std::fs::create_dir_all(&probe_dir).is_err() {
        return false;
    }
    let probe_c = probe_dir.join("probe.c");
    if std::fs::write(&probe_c, src).is_err() {
        let _ = std::fs::remove_dir_all(&probe_dir);
        return false;
    }

    let mut build = cc::Build::new();
    build
        .file(&probe_c)
        .out_dir(&probe_dir)
        .cargo_metadata(false)
        .cargo_warnings(false);
    for inc in include_paths {
        build.include(inc);
    }

    let ok = build.try_compile(&format!("zeta_probe_{name}")).is_ok();
    let _ = std::fs::remove_dir_all(&probe_dir);
    ok
}

fn add_include_paths(build: &mut cc::Build, include_paths: &[PathBuf]) {
    for inc in include_paths {
        if Path::new(inc).exists() {
            build.include(inc);
        }
    }
}

fn main() {
    println!("cargo:rerun-if-changed=csrc/rime_shim.c");
    println!("cargo:rerun-if-changed=csrc/rime_shim.h");
    println!("cargo:rerun-if-env-changed=RIME_DIR");

    let mut include_paths = Vec::new();
    if let Some(rime_dir) = std::env::var_os("RIME_DIR").map(PathBuf::from) {
        let inc = rime_dir.join("include");
        let lib = rime_dir.join("lib");
        if inc.exists() {
            include_paths.push(inc);
        }
        if lib.exists() {
            println!("cargo:rustc-link-search=native={}", lib.display());
        } else {
            println!("cargo:rustc-link-search=native={}", rime_dir.display());
        }
        println!("cargo:rustc-link-lib=rime");
    } else if let Ok(lib) = pkg_config::Config::new().probe("rime") {
        include_paths = lib.include_paths;
    } else {
        println!("cargo:rustc-link-lib=rime");
    }

    let has_highlight = probe_c_snippet(
        "rime_highlight",
        &include_paths,
        r#"
#include <rime_api.h>
void zeta_probe_rime_highlight(RimeApi* api, RimeSessionId session) {
    if (RIME_API_AVAILABLE(api, highlight_candidate)) {
        api->highlight_candidate(session, 0);
    }
}
"#,
    );

    let has_preview = has_highlight
        && probe_c_snippet(
            "rime_preview",
            &include_paths,
            r#"
#include <rime_api.h>
void zeta_probe_rime_preview(RimeApi* api, RimeSessionId session) {
    RIME_STRUCT(RimeCandidatePreview, pv);
    if (RIME_API_AVAILABLE(api, get_candidate_preview) &&
        RIME_API_AVAILABLE(api, free_candidate_preview)) {
        if (api->get_candidate_preview(session, &pv)) {
            (void)pv.text_after_selection;
            api->free_candidate_preview(&pv);
        }
    }
}
"#,
        );

    let mut build = cc::Build::new();
    build.file("csrc/rime_shim.c").include("csrc");
    add_include_paths(&mut build, &include_paths);
    if has_highlight {
        build.define("ZETA_HAVE_RIME_HIGHLIGHT_CANDIDATE", None);
    }
    if has_preview {
        build.define("ZETA_HAVE_RIME_CANDIDATE_PREVIEW", None);
    }

    build.compile("zeta_rime_shim");
}
