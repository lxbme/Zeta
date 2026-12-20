use std::{fs, path::Path};
use tempfile::tempdir;
use zeta_engine::{BuildReport, Bundle, Lang, LexemeKey, Manifest, WordId, compile};

fn build(dir: &Path, inputs: &[(&str, &[u8])]) -> BuildReport {
    let mut manifest = String::new();
    for (i, (format, data)) in inputs.iter().enumerate() {
        fs::write(dir.join(i.to_string()), data).unwrap();
        manifest += &format!("[[sources]]\npath='{i}'\nformat='{format}'\n");
    }
    let path = dir.join("manifest.toml");
    fs::write(&path, manifest).unwrap();
    compile(&Manifest::load(&path).unwrap(), &dir.join("out.zet")).unwrap()
}

fn compile_bytes(rows: &str) -> (Vec<u8>, BuildReport) {
    let dir = tempdir().unwrap();
    let report = build(dir.path(), &[("lexicon", rows.as_bytes())]);
    (fs::read(dir.path().join("out.zet")).unwrap(), report)
}

fn key(text: &str, reading: &str) -> LexemeKey {
    LexemeKey::new(
        Lang::Chinese,
        &reading.split_whitespace().collect::<Vec<_>>(),
        text,
    )
    .unwrap()
}

fn id(b: &Bundle, text: &str, reading: &str) -> WordId {
    b.word_id(&key(text, reading)).unwrap()
}

#[test]
fn stable_build() {
    let (a, first) = compile_bytes("银\tyin\t2\n行\thang\t1\n银\tYIN\t5\n");
    let (reordered_a, second) = compile_bytes("银\tYIN\t5\n银\tyin\t2\n行\thang\t1\n");
    assert_eq!(a, reordered_a);
    assert_eq!(first.words, 2);
    assert_eq!(first.duplicates, 1);
    assert_eq!(first.sha256, second.sha256);
    assert_ne!(first.sources[0].sha256, second.sources[0].sha256);
}

#[test]
fn bad_offsets() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("truncated.zet");
    let (bytes, _) = compile_bytes("行\thang\t1\n");
    for len in 0..bytes.len() {
        fs::write(&path, &bytes[..len]).unwrap();
        assert!(Bundle::open(&path).is_err(), "length {len}");
    }
}

#[test]
fn polyphone_rebuild() {
    let dir = tempdir().unwrap();
    let words = "行\thang\t1\n行\txing\t2\n银\tyin\t2\n";
    let pairs = "银\tyin\t行\thang\t10\n";
    let load = |rows: &str| {
        build(
            dir.path(),
            &[("pairs", pairs.as_bytes()), ("lexicon", rows.as_bytes())],
        );
        Bundle::open(&dir.path().join("out.zet")).unwrap()
    };
    let first = load(words);
    let second = load(&format!("啊\ta\t1\n{words}"));
    assert_ne!(id(&first, "行", "hang"), id(&second, "行", "hang"));
    let lookup = |b: &Bundle| {
        let prev = Some(id(b, "银", "yin"));
        let hang = id(b, "行", "hang");
        let xing = id(b, "行", "xing");
        assert!(b.model().log_prob(prev, hang) > b.model().log_prob(prev, xing));
        assert!(b.model().log_prob(None, hang) < b.model().log_prob(None, xing));
        (b.key(hang).unwrap().clone(), b.key(xing).unwrap().clone())
    };
    let before = lookup(&first);
    assert_eq!(before, (key("行", "hang"), key("行", "xing")));
    assert_eq!(lookup(&second), before);
}

#[test]
fn rime_rows_and_prefixes() {
    let dir = tempdir().unwrap();
    let long = "山".repeat(29);
    let reading = ["shan"; 29].join(" ");
    let mut data = format!(
        "# header ...\n啊\ta\t5\n...\r\n# ...\n山\tshan\n山\tshan\n衫\tshan\t0\n{long}\t{reading}\t2\n\
        无\t\n只\t10\n非\tnotapinyin\n山山\tshan\n山\tshan\t-7\n"
    ).into_bytes();
    data.extend(b"\xff\n");
    let report = build(dir.path(), &[("rime", &data)]);
    let source = &report.sources[0];
    assert_eq!(report.words, 3);
    assert_eq!(source.accepted, 4);
    assert_eq!(source.unknown_frequency, 2);
    assert_eq!(source.rejected.len(), 6);
    assert_eq!(source.rejected[0].line, 9);
    assert_eq!(report.pairs, 0);
    assert!(report.unigram_only);
    let bundle = Bundle::open(&dir.path().join("out.zet")).unwrap();
    assert_eq!(bundle.digest(), report.sha256);
    assert!(bundle.word_id(&key("啊", "a")).is_none());
    assert_eq!(bundle.frequency(id(&bundle, "山", "shan")), None);
    assert_eq!(bundle.frequency(id(&bundle, "衫", "shan")), Some(0));
    assert_eq!(bundle.syllable("LÜ"), bundle.syllable("lv"));
    assert!(bundle.syllable("lv").is_some());
    assert_eq!(bundle.syllable("lvyou"), None);
    let shan = bundle.syllable("shan").unwrap();
    let mut cursor = bundle.root().step(shan).unwrap();
    let first: Vec<_> = cursor
        .terminals()
        .map(|id| bundle.key(id).unwrap().text())
        .collect();
    assert_eq!(first, ["山", "衫"]);
    for _ in 2..29 {
        assert!(cursor.has_children());
        cursor = cursor.step(shan).unwrap();
        assert!(cursor.terminals().next().is_none());
    }
    cursor = cursor.step(shan).unwrap();
    assert_eq!(
        cursor.terminals().collect::<Vec<_>>(),
        [id(&bundle, &long, &reading)]
    );
    assert!(!cursor.has_children());
    assert!(cursor.step(shan).is_none());
}

#[test]
fn smoothed_scores_and_corpus_boundaries() {
    let dir = tempdir().unwrap();
    let words = "我\two\t1\n叫\tjiao\t2\n行\txing\t0\n行\thang\n";
    let segmented = "我 叫\n我 叫\n叫 我\n叫 行 我\n叫 未 我\n";
    let report = build(
        dir.path(),
        &[
            ("lexicon", words.as_bytes()),
            ("segmented", segmented.as_bytes()),
        ],
    );
    assert_eq!(report.pairs, 2);
    assert!(!report.unigram_only);
    assert_eq!(report.sources[1].rejected.len(), 2);
    let bytes = fs::read(dir.path().join("out.zet")).unwrap();
    let keyed =
        "我\two\t叫\tjiao\t1\n叫\tjiao\t我\two\t1\n我\two\t叫\tjiao\t1\n叫\tjiao\t未\twei\t4\n";
    let report = build(
        dir.path(),
        &[("lexicon", words.as_bytes()), ("pairs", keyed.as_bytes())],
    );
    assert_eq!(report.sources[1].rejected.len(), 1);
    assert_eq!(bytes, fs::read(dir.path().join("out.zet")).unwrap());
    let bundle = Bundle::open(&dir.path().join("out.zet")).unwrap();
    let model = bundle.model();
    let wo = id(&bundle, "我", "wo");
    let jiao = id(&bundle, "叫", "jiao");
    let hang = id(&bundle, "行", "hang");
    let xing = id(&bundle, "行", "xing");
    assert_eq!(model.log_prob(Some(hang), wo), model.log_prob(None, wo));
    assert!(model.log_prob(Some(wo), jiao) > model.log_prob(None, jiao));
    for prev in [None, Some(wo), Some(jiao)] {
        let seen: f32 = [wo, jiao, hang, xing]
            .iter()
            .map(|id| model.log_prob(prev, *id).exp())
            .sum();
        let unseen = model.unseen_log_prob(prev).exp();
        assert!(unseen > 0.0);
        assert!((seen + unseen - 1.0).abs() < 1e-6);
    }
}

#[test]
fn provenance_release_and_atomic_install() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("current.zet");
    let manifest = dir.path().join("manifest.toml");
    let rows = dir.path().join("lex.tsv");
    let write = |extra: &str| {
        fs::write(
            &manifest,
            format!("[[sources]]\npath='lex.tsv'\nformat='lexicon'\nscale=3\n{extra}"),
        )
        .unwrap()
    };
    write("");
    fs::write(&rows, "山\tshan\t2\n山\tSHAN\t4\n").unwrap();
    let mut local = Manifest::load(&manifest).unwrap();
    let report = compile(&local, &path).unwrap();
    let bundle = Bundle::open(&path).unwrap();
    assert_eq!(bundle.frequency(id(&bundle, "山", "shan")), Some(12));
    local.release = true;
    assert!(compile(&local, &path).is_err());
    for (source, license, release) in [
        ("unknown", "MIT", true),
        ("fixture", "unknown", true),
        ("fixture", "MIT", false),
        ("fixture", "MIT", true),
    ] {
        write(&format!(
            "source='{source}'\nlicense='{license}'\nversion='1'\nredistributable={release}\nsha256='{}'",
            report.sources[0].sha256
        ));
        let mut pinned = Manifest::load(&manifest).unwrap();
        pinned.release = true;
        assert_eq!(
            compile(&pinned, &path).is_ok(),
            source == "fixture" && license == "MIT" && release
        );
    }
    fs::write(&rows, "银\tyin\t3\n").unwrap();
    assert!(compile(&Manifest::load(&manifest).unwrap(), &path).is_err());
    write("");
    fs::write(&rows, "银\tyin\t18446744073709551615\n").unwrap();
    assert!(compile(&Manifest::load(&manifest).unwrap(), &path).is_err());
    assert_eq!(Bundle::open(&path).unwrap().digest(), report.sha256);
}

#[test]
fn cli_build_reports_raw_and_output_digests() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("cli.zet");
    let run = |manifest: &Path| {
        std::process::Command::new(env!("CARGO_BIN_EXE_zeta-dict"))
            .args(["build", "--release", "--manifest"])
            .arg(manifest)
            .arg("--out")
            .arg(&path)
            .output()
            .unwrap()
    };
    let out = run(Path::new("tests/data/manifest.toml"));
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let bundle = Bundle::open(&path).unwrap();
    assert_eq!(report["sha256"], bundle.digest());
    assert_eq!(
        report["sources"][0]["sha256"],
        "33ebff72b79395e4d0fc69357834e5457175fb7a393f4dde76ffe8e13cb824d4"
    );
    assert_eq!(report["pairs"], 6);
    build(dir.path(), &[("lexicon", "银\tyin\t1\n".as_bytes())]);
    assert!(!run(&dir.path().join("manifest.toml")).status.success());
    assert_eq!(Bundle::open(&path).unwrap().digest(), bundle.digest());
}

#[test]
fn inconsistent_sections_rejected_even_with_fresh_checksum() {
    use sha2::{Digest, Sha256};
    let dir = tempdir().unwrap();
    let path = dir.path().join("out.zet");
    build(
        dir.path(),
        &[
            ("lexicon", "我\two\t1\n叫\tjiao\t2\n".as_bytes()),
            ("pairs", "我\two\t叫\tjiao\t2\n".as_bytes()),
        ],
    );
    let bytes = fs::read(&path).unwrap();
    let mut corrupted = bytes.clone();
    corrupted[12] ^= 1;
    fs::write(&path, corrupted).unwrap();
    assert!(Bundle::open(&path).is_err());

    // ZET v1 has six offset/length pairs after magic, version, endian tag and digest.
    let offset = |i: usize| {
        let pos = 44 + i * 8;
        u32::from_le_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize
    };
    for (pos, value) in [
        (0, 0),
        (4, 2),
        (8, 0),
        (44, u32::MAX),
        (48, u32::MAX),
        (offset(0), 0),
        (offset(1) + 4, 0),
        (offset(1) + 12, u32::MAX),
        (offset(2), u32::MAX),
        (offset(3), u32::MAX),
        (offset(4), 0),
        (offset(5), 2),
        (offset(5) + 4, u32::MAX),
        (offset(5) + 8, 0),
    ] {
        let mut data = bytes.clone();
        data[pos..pos + 4].copy_from_slice(&value.to_le_bytes());
        let checksum = Sha256::digest(&data[44..]);
        data[12..44].copy_from_slice(&checksum);
        fs::write(&path, data).unwrap();
        assert!(Bundle::open(&path).is_err(), "bad field at {pos}");
    }
}

#[test]
fn output_cannot_replace_a_source_or_its_manifest() {
    let dir = tempdir().unwrap();
    build(dir.path(), &[("lexicon", "山\tshan\t1\n".as_bytes())]);
    let path = dir.path().join("manifest.toml");
    let manifest = Manifest::load(&path).unwrap();
    for input in [dir.path().join("./0"), path] {
        let original = fs::read(&input).unwrap();
        assert!(compile(&manifest, &input).is_err());
        assert_eq!(fs::read(&input).unwrap(), original);
    }
}

#[test]
fn rejection_summary_counts_each_bad_row_once() {
    let dir = tempdir().unwrap();
    let report = build(
        dir.path(),
        &[("rime", "...\n山\tshan\n无\n无\t1\n山山\tshan\n".as_bytes())],
    );
    let source = &serde_json::to_value(&report).unwrap()["sources"][0];
    assert_eq!(
        source["rejection_counts"],
        serde_json::json!({
            "missing reading":2, "reading length mismatch":1
        })
    );
}
