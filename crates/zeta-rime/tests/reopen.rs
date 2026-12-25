use std::path::Path;
use zeta_core::PinyinEngine;
use zeta_rime::RimePinyinEngine;

#[test]
fn reopening_rime_deploys_and_decodes_in_the_new_profile() {
    let shared = Path::new("/usr/share/rime-data");
    if !shared.join("pinyin_simp.schema.yaml").is_file() {
        return;
    }

    let root = tempfile::tempdir().unwrap();
    for profile in ["first", "second"] {
        let user = root.path().join(profile);
        let engine = RimePinyinEngine::new(shared, &user, "pinyin_simp").unwrap();
        assert!(user.join("installation.yaml").is_file());
        assert!(engine.query("nihao", 5).iter().any(|c| c.text == "你好"));
    }
}
