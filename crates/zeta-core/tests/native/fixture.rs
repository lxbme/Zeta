use std::fs;
use std::sync::Arc;
use zeta_engine::{Bundle, Manifest, compile};

pub fn bundle(words: &str) -> Arc<Bundle> {
    let dir = tempfile::tempdir().unwrap();
    let path = |name| dir.path().join(name);
    let source = format!(
        "你好\tni hao\t60\n拟好\tni hao\t1\n查看\tcha kan\t30\n日志\tri zhi\t40\n林\tlin\t30\n榆\tyu\t18\n蘑\tmo\t15\n钰\tyu\t1\n墨\tmo\t1\n我\two\t30\n叫\tjiao\t30\n来了\tlai le\t20\n{words}"
    );
    fs::write(path("lexicon"), source).unwrap();
    fs::write(path("pairs"), "我\two\t叫\tjiao\t10\n").unwrap();
    fs::write(path("manifest"), "[[sources]]\npath='lexicon'\nformat='lexicon'\n[[sources]]\npath='pairs'\nformat='pairs'\n").unwrap();
    let report = compile(&Manifest::load(&path("manifest")).unwrap(), &path("out")).unwrap();
    assert!(report.sources.iter().all(|s| s.rejected.is_empty()));
    Arc::new(Bundle::open(&path("out")).unwrap())
}
