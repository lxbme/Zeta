use std::fs;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value, json};

const GOOD: &str = r#"{"name":"greeting","app_class":"firefox","app_title":"Slack","keystrokes":"nihao ","expected":"你好"}"#;
const BAD: &str = r#"{"name":"wrong","app_class":"firefox","app_title":"Slack","keystrokes":"nihao ","expected":"再见"}"#;

fn bench(cases: &[&str], args: &[&str]) -> Output {
    run_bench(cases, args, true)
}

fn run_bench(cases: &[&str], args: &[&str], force_mock: bool) -> Output {
    static NEXT_ID: AtomicUsize = AtomicUsize::new(0);
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("zeta-bench-{}-{id}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("cases.json"), format!("[{}]", cases.join(","))).unwrap();
    fs::write(
        dir.join("config.toml"),
        "[general]\nrime_shared_data_dir = 'missing-assets'\n\
         [lexicon]\nuser_words_path = 'user_words.txt'\n\
         [llm]\nactive_profile = 'disabled'\n",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_zeta-cli"))
        .current_dir(&dir)
        .env("HOME", &dir)
        .env("XDG_CONFIG_HOME", &dir)
        .env("XDG_DATA_HOME", &dir)
        .env("XDG_RUNTIME_DIR", &dir)
        .env("TMPDIR", &dir)
        .args(force_mock.then_some("--mock-pinyin"))
        .args(["--config", "config.toml", "bench", "-f", "cases.json"])
        .args(args)
        .output()
        .unwrap();
    fs::remove_dir_all(dir).unwrap();
    output
}

#[test]
fn strict_failure() {
    let run = bench(&[BAD], &["--strict"]);
    assert!(!run.status.success());
    assert!(
        String::from_utf8_lossy(&run.stdout).contains("[FAIL] wrong"),
        "{run:?}"
    );
    assert!(String::from_utf8_lossy(&run.stderr).contains("wrong"));
}

#[test]
fn backend_mismatch() {
    for args in [
        &["--strict", "--require-backend", "librime"][..],
        &["--require-backend", "librime"][..],
    ] {
        let run = bench(&[GOOD], args);
        assert!(!run.status.success());
        let error = String::from_utf8_lossy(&run.stderr);
        assert!(
            error.contains("mock") && error.contains("librime"),
            "{run:?}"
        );
    }
}

#[test]
fn automatic_fallback_reports_the_actual_backend() {
    let run = run_bench(
        &[GOOD],
        &["--strict", "--require-backend", "librime", "--jsonl"],
        false,
    );
    assert!(!run.status.success(), "{run:?}");
    let stdout = String::from_utf8(run.stdout).unwrap();
    let summary: Value = serde_json::from_str(stdout.lines().last().unwrap()).unwrap();
    assert_eq!(summary["backend"], "mock");
    assert_eq!(summary["total"], 1);
    assert_eq!(summary["failed"], json!([]));
}

#[test]
fn empty_suite() {
    let run = bench(&[], &["--strict"]);
    assert!(!run.status.success());
    assert!(
        String::from_utf8_lossy(&run.stderr).contains("empty"),
        "{run:?}"
    );
}

#[test]
fn strict_success() {
    let run = bench(&[GOOD], &["--strict", "--require-backend", "mock"]);
    assert!(run.status.success(), "{run:?}");
    assert!(String::from_utf8_lossy(&run.stdout).contains("1/1 passed"));
}

#[test]
fn non_strict_reports_failures_without_failing_the_command() {
    let run = bench(&[BAD], &[]);
    assert!(run.status.success(), "{run:?}");
    assert!(String::from_utf8_lossy(&run.stdout).contains("[FAIL] wrong"));
}

#[test]
fn jsonl_includes_case_and_summary_even_on_failure() {
    let run = bench(&[BAD, GOOD], &["--strict", "--jsonl"]);
    assert!(!run.status.success());
    let rows: Vec<Value> = String::from_utf8(run.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["type"], "case");
    assert_eq!(rows[0]["name"], "wrong");
    assert_eq!(rows[0]["actual"], "你好");
    assert_eq!(rows[0]["expected"], "再见");
    assert_eq!(rows[0]["passed"], false);
    assert_eq!(rows[1]["name"], "greeting");
    assert_eq!(rows[1]["passed"], true);
    assert_eq!(rows[2]["type"], "summary");
    assert_eq!(rows[2]["backend"], "mock");
    assert_eq!(rows[2]["total"], 2);
    assert_eq!(rows[2]["failed"], json!(["wrong"]));
}
