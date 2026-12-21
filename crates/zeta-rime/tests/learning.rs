use std::path::PathBuf;
use zeta_core::PinyinEngine;
use zeta_rime::RimePinyinEngine;

// ZETA_ICE_SHARED and ZETA_ICE_BUILD must point to the shared directory
// and a deployed Ice build (with Wanxiang) respectively. Never copy a UserDB.
#[test]
#[ignore = "requires deployed Rime Ice with the Wanxiang grammar and librime 1.18+"]
fn private_rime_learning() {
    let shared = PathBuf::from(std::env::var_os("ZETA_ICE_SHARED").unwrap());
    let assets = PathBuf::from(std::env::var_os("ZETA_ICE_BUILD").unwrap());
    let profile = tempfile::tempdir().unwrap();
    let deployed = profile.path().join("build");
    std::fs::create_dir(&deployed).unwrap();
    for file in std::fs::read_dir(assets).unwrap() {
        let file = file.unwrap();
        if file.file_type().unwrap().is_file() {
            std::fs::copy(file.path(), deployed.join(file.file_name())).unwrap();
        }
    }
    let schema = deployed.join("rime_ice.schema.yaml");
    let before = std::fs::read(&schema).unwrap();
    let open = || RimePinyinEngine::new_with_learning(&shared, profile.path(), "rime_ice").unwrap();
    let engine = open();
    assert!(engine.supports_word_learning());
    let top = |raw| engine.query(raw, 9)[0].text.clone();
    let name = &["lin", "yu", "mo"];
    let other = &["luo", "yun", "xi"];
    let raw = "wohelinyumoyiqichifan";
    let expected = "我和林钰墨一起吃饭";
    let base = top(raw);
    assert_ne!(base, expected);
    for _ in 0..3 {
        assert_eq!(top(raw), base);
    }
    assert!(engine.learn_word(name, "林钰墨").unwrap());
    assert!(!engine.learn_word(name, "林钰墨").unwrap());
    assert_eq!(top(raw), expected);
    assert_eq!(top("linyumolaile"), "林钰墨来了");
    assert_eq!(top("wojiaolinyumo"), "我叫林钰墨");
    assert!(engine.learn_word(&["li", "xiang"], "李想").unwrap());
    assert_eq!(top("wojiaolixiang"), "我叫李想");
    assert_eq!(top("wodelixiang"), "我的理想");
    assert!(engine.learn_word(other, "罗筠熙").unwrap());
    assert!(engine.learn_word(name, "林钰我").is_err());
    assert_eq!(top(raw), expected);
    assert!(!engine.forget_word(&["lin", "yu", "me"], "林钰墨").unwrap());
    assert!(engine.forget_word(name, "林钰墨").unwrap());
    assert_eq!(top(raw), base);
    assert_eq!(top("luoyunxilaile"), "罗筠熙来了");
    assert_eq!(top("wojiaolixiang"), "我叫李想");
    assert!(!engine.forget_word(name, "林钰墨").unwrap());
    engine.clear_learned_words().unwrap();
    assert_ne!(top("luoyunxilaile"), "罗筠熙来了");
    assert!(engine.learn_word(name, "林钰墨").unwrap());
    drop(engine);
    let clean = open();
    assert_eq!(clean.query(raw, 9)[0].text, base);
    assert!(clean.learn_word(name, "林钰墨").unwrap());
    assert_eq!(clean.query(raw, 9)[0].text, expected);
    drop(clean);
    assert_eq!(std::fs::read(schema).unwrap(), before);
    assert_eq!(profile.path().read_dir().unwrap().count(), 1);
}
