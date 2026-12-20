use anyhow::{Result, ensure};
use serde::Serialize;
use serde_json::json;

use super::BenchCase;

/// Counts each case once per strategy, including every run in a comparison.
#[derive(Serialize)]
#[serde(tag = "type", rename = "summary")]
pub(super) struct BenchSummary {
    backend: &'static str,
    total: usize,
    failed: Vec<String>,
}

impl BenchSummary {
    pub(super) fn new(backend: &'static str) -> Self {
        Self {
            backend,
            total: 0,
            failed: Vec::new(),
        }
    }

    pub(super) fn record(
        &mut self,
        case: &BenchCase,
        strategy: &str,
        actual: &str,
        jsonl: bool,
    ) -> bool {
        let passed = actual == case.expected;
        self.total += 1;
        if !passed {
            self.failed.push(case.name.clone());
        }
        if jsonl {
            let row = json!({
                "type": "case",
                "backend": self.backend,
                "strategy": strategy,
                "name": case.name,
                "category": case.category,
                "actual": actual,
                "expected": case.expected,
                "passed": passed,
            });
            println!("{row}");
        } else {
            println!(
                "  [{}] {} ({})\n      got:      {:?}\n      expected: {:?}",
                if passed { "PASS" } else { "FAIL" },
                case.name,
                case.category,
                actual,
                case.expected
            );
        }
        passed
    }

    pub(super) fn validate_backend(&self, required: Option<&str>) -> Result<()> {
        if let Some(required) = required {
            ensure!(
                self.backend == required,
                "benchmark requires backend {required}, got {}",
                self.backend
            );
        }
        Ok(())
    }

    pub(super) fn validate(&self, required: Option<&str>) -> Result<()> {
        self.validate_backend(required)?;
        ensure!(self.total > 0, "empty benchmark suite");
        ensure!(
            self.failed.is_empty(),
            "{} of {} benchmark cases failed ({})",
            self.failed.len(),
            self.total,
            self.failed.join(", ")
        );
        Ok(())
    }
}

pub(super) fn replay(cfg: &zeta_cli::replay::RunConfig) -> Result<()> {
    use std::io::{BufWriter, Write};
    let report = zeta_cli::replay::run_suite(cfg)?;
    let mut output = BufWriter::new(std::io::stdout().lock());
    serde_json::to_writer(&mut output, &report)?;
    writeln!(output)?;
    output.flush()?;
    Ok(())
}
