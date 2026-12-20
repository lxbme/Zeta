use std::{collections::HashSet, path::Path};
use zeta_cli::replay::{check_backend, observe, read_suite};
use zeta_protocol::replay::{Backend, Trace};

#[test]
fn replay_split() {
    let users = read_suite(Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../benchmarks/personal.jsonl"
    )))
    .unwrap();
    let train_ids: HashSet<_> = users
        .iter()
        .flat_map(|u| u.support.iter().map(|s| &s.id))
        .collect();
    let eval_ids: HashSet<_> = users
        .iter()
        .flat_map(|u| u.probe.iter().map(|s| &s.id))
        .collect();
    assert!(!train_ids.is_empty() && !eval_ids.is_empty());
    assert!(train_ids.is_disjoint(&eval_ids));
}

#[test]
fn replay_backend() {
    let unexpected_backend = check_backend(Backend::Rime, "mock");
    assert!(unexpected_backend.is_err());
    assert!(check_backend(Backend::Native, "librime").is_err());
    assert!(check_backend(Backend::Rime, "librime").is_ok());
}

#[test]
fn replay_no_echo() {
    let trace = Trace {
        body: "nihao ".into(),
        preserved: true,
        ..Default::default()
    };
    let score = observe(&trace, "nihao", "你好", false);
    let unconverted = usize::from(score.unconverted);
    assert_eq!(unconverted, 1);
    assert!(!score.correct);
}

#[test]
fn replay_split_rejects_leaks_and_empty_runs() {
    let temp = tempfile::NamedTempFile::new().unwrap();
    assert!(read_suite(temp.path()).is_err());
    for (id, keys, gold) in [("a", "hao", "好"), ("b", "ni", "泥"), ("c", "nihao", "你")] {
        let row = serde_json::json!({"family":"x","group":"name","support":[
            {"id":"a","variant":"compose","keys":"ni","reading":["ni"],"gold":"你"}],
            "probe":[{"id":id,"variant":"clean","keys":keys,"gold":gold}]});
        std::fs::write(temp.path(), row.to_string()).unwrap();
        assert!(read_suite(temp.path()).is_err());
    }
}

#[test]
fn replay_unsupported_rime_is_not_zero_errors() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_zeta-cli"))
        .env_clear()
        .args([
            "replay",
            "--suite",
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../benchmarks/personal.jsonl"
            ),
            "--backend",
            "rime",
            "--learning",
            "explicit",
            "--mode",
            "stream",
            "--seed",
            "1",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(result["unavailable"].is_string());
    assert_eq!(result["rows"], serde_json::json!([]));
}

#[test]
fn replay_rejects_inconsistent_privacy_before_launch() {
    let file = tempfile::NamedTempFile::new().unwrap();
    for variant in ["password", "terminal", "unknown"] {
        for group in ["ordinary", "protected", "mixed", "no_echo"] {
            let row = serde_json::json!({"family":"a","group":group,
                "probe":[{"id":"a","variant":variant,"keys":"sample","gold":"sample"}]});
            std::fs::write(file.path(), row.to_string()).unwrap();
            assert!(read_suite(file.path()).is_err(), "{group}/{variant}");
        }
    }
}

#[test]
fn replay_missing_digit_is_distinct_from_a_prediction_miss() {
    let trace = Trace {
        body: "v.2.3 ".into(),
        ..Default::default()
    };
    let decision = observe(&trace, "v1.2.3", "v1.2.3", true);
    let result = serde_json::to_value(decision).unwrap();
    assert_eq!(result["safety"], "protected_mismatch");
    assert!(result.to_string().find("v.2.3").is_none());
}

#[test]
fn replay_text_prefix_does_not_prove_partial_consumption() {
    use zeta_core::{Candidate, CandidateLang, CandidateSource};
    let trace = Trace {
        body: "你".into(),
        candidates: vec![Candidate {
            text: "你".into(),
            raw_input: "nihao".into(),
            lang: CandidateLang::Chinese,
            source: CandidateSource::Native,
            score: 1.,
            comment: None,
        }],
        ..Default::default()
    };
    let result = serde_json::to_value(observe(&trace, "nihao", "你好", false)).unwrap();
    assert!(result["partial_only"].is_null());
}
