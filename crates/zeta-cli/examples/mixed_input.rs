//! Offline engine replay. From the workspace root:
//! cargo run --release -p zeta-cli --example mixed_input -- > target/mixed.json
//! python3 scripts/mixed_input_stats.py target/mixed.json [--baseline target/old.json]
//!
//! One synthetic case per stable id. `expected` is inserted text, excluding any
//! existing prefix. Use popup_keys or popup_expected for mode-specific behavior.
//! Guards are controls within the small CI dictionary's vocabulary. Always run
//! the full suite with real Rime before concluding that a behavior works.
//! Use english.* for verbatim English with ordinary spaces, and zh.* for a
//! single pinyin reading followed by Space. Other ids group related workflows.
use anyhow::{Context, Result, bail, ensure};
use clap::Parser;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{collections::HashSet, path::PathBuf, sync::Arc};
use zeta_core::{
    EngineAction, EnglishLexicon, InputMode, KeyEvent, KeyModifiers, MemoryStore, MockPinyinEngine,
    PinyinEngine, WindowInfo, ZetaConfig, ZetaEngine, keysym,
};

#[derive(Parser)]
struct Args {
    #[arg(short, long, default_value = "benchmarks/mixed_input.json")]
    file: PathBuf,
    /// Exercise the offline CI controls. Never fall back to this automatically.
    #[arg(long)]
    mock_pinyin: bool,
    /// Directory containing rime_ice.schema.yaml. Defaults to installed Rime Ice.
    #[arg(long, conflicts_with = "mock_pinyin")]
    rime_dir: Option<PathBuf>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Case {
    id: String,
    keys: String,
    expected: String,
    popup_keys: Option<String>,
    popup_expected: Option<String>,
    app: Option<String>,
    title: Option<String>,
    /// Text owned by the application before the first keystroke.
    #[serde(default)]
    prefix: String,
    /// Literals that must survive even when the Chinese conversion is wrong.
    #[serde(default)]
    protect: Vec<String>,
    /// Expected text after a separate Alt+Backspace, once conversion succeeded.
    undo: Option<String>,
    /// Keys sent to a different window before focusing the target field.
    previous: Option<String>,
    previous_expected: Option<String>,
    previous_active: Option<String>,
    #[serde(default)]
    guard: bool,
}

fn events(keys: &str) -> Result<Vec<KeyEvent>> {
    let mut rest = keys;
    let mut out = Vec::new();
    while let Some(ch) = rest.chars().next() {
        rest = &rest[ch.len_utf8()..];
        if ch != '<' {
            ensure!(
                ch.is_ascii_graphic() || ch == ' ',
                "expected printable ASCII keys"
            );
            out.push(KeyEvent::from_char(ch));
            continue;
        }
        let (tag, tail) = rest.split_once('>').context("unclosed key tag")?;
        rest = tail;
        let key = match tag {
            "BS" | "ALT+BS" => keysym::BACKSPACE,
            "LEFT" => keysym::LEFT,
            "RIGHT" => keysym::RIGHT,
            "ENTER" => keysym::RETURN,
            "TAB" => keysym::TAB,
            "ESC" => keysym::ESCAPE,
            "LT" => '<' as u32,
            _ => bail!("unknown key tag <{tag}>"),
        };
        out.push(KeyEvent::special(
            key,
            KeyModifiers {
                alt: tag == "ALT+BS",
                ..Default::default()
            },
        ));
    }
    Ok(out)
}

/// Echo the text before the caret on every key. A deletion past the start or
/// into the protected prefix is a failure even if a later commit hides it.
#[derive(Default)]
struct Field {
    left: String,
    right: String,
    damaged: bool,
}

impl Field {
    fn apply(&mut self, ev: &KeyEvent, action: EngineAction, prefix: &str) -> bool {
        let mut flipped = false;
        match action {
            EngineAction::Commit {
                text,
                delete_before_chars,
                is_undo_flip,
                ..
            } => {
                for _ in 0..delete_before_chars {
                    if self.left.pop().is_none() {
                        self.damaged = true;
                        break;
                    }
                }
                self.damaged |= !self.left.starts_with(prefix);
                self.left.push_str(&text);
                flipped = is_undo_flip;
            }
            // A forwarded Alt+Backspace belongs to the host. It is never proof of IME undo.
            EngineAction::PassThrough { .. } if !ev.modifiers.alt => match ev.keyval {
                keysym::BACKSPACE => {
                    self.left.pop();
                }
                keysym::LEFT => {
                    if let Some(ch) = self.left.pop() {
                        self.right.insert(0, ch);
                    }
                }
                keysym::RIGHT => {
                    if !self.right.is_empty() {
                        self.left.push(self.right.remove(0));
                    }
                }
                keysym::RETURN => self.left.push('\n'),
                keysym::TAB => self.left.push('\t'),
                _ => {
                    if let Some(ch) = ev.as_ascii_char() {
                        self.left.push(ch);
                    }
                }
            },
            _ => {}
        }
        if !prefix.is_empty() {
            self.damaged |= !self.text().starts_with(prefix);
        }
        flipped
    }

    fn text(&self) -> String {
        format!("{}{}", self.left, self.right)
    }
}

fn replay(case: &Case, engine: &mut ZetaEngine, mode: InputMode) -> Result<serde_json::Value> {
    let mut previous = None;
    if let Some(keys) = &case.previous {
        engine.set_window(WindowInfo {
            app_class: "firefox".into(),
            app_title: "Previous".into(),
        });
        let mut field = Field::default();
        for ev in events(keys)? {
            field.apply(&ev, engine.process_key(&ev, Some(&field.left)), "");
        }
        previous = Some(json!({"text": field.text(), "active": engine.active_raw()}));
        // The Wayland frontend sends Reset on deactivation, then FocusIn.
        engine.reset();
    }
    engine.set_window(WindowInfo {
        app_class: case.app.as_deref().unwrap_or("Notepad.exe").into(),
        app_title: case.title.as_deref().unwrap_or("Untitled").into(),
    });
    let (keys, expected) = match mode {
        InputMode::PreeditPopup => (
            case.popup_keys.as_ref().unwrap_or(&case.keys),
            case.popup_expected.as_ref().unwrap_or(&case.expected),
        ),
        InputMode::StreamReplace => (&case.keys, &case.expected),
    };
    let mut field = Field {
        left: case.prefix.clone(),
        ..Default::default()
    };
    let mut top = None;
    let keys = events(keys)?;
    ensure!(!keys.is_empty(), "empty key sequence");
    if case.id.starts_with("zh.") {
        ensure!(
            keys.len() > 1
                && keys.last().unwrap().keyval == keysym::SPACE
                && keys[..keys.len() - 1].iter().all(|ev| ev
                    .as_ascii_char()
                    .is_some_and(|c| c.is_ascii_alphabetic() || c == '\'')),
            "Chinese first-commit probes require one reading and a final Space"
        );
    }
    for (i, ev) in keys.iter().enumerate() {
        if i + 1 == keys.len() && ev.keyval == keysym::SPACE {
            top = engine.candidates().first().map(|c| c.text.clone());
        }
        let action = engine.process_key(ev, Some(&field.left));
        field.apply(ev, action, &case.prefix);
    }
    let text = field.text();
    let pending = engine.preedit().to_owned();
    let mut undo = None;
    if case.undo.is_some() && text == format!("{}{expected}", case.prefix) && pending.is_empty() {
        let ev = KeyEvent::special(
            keysym::BACKSPACE,
            KeyModifiers {
                alt: true,
                ..Default::default()
            },
        );
        let action = engine.process_key(&ev, Some(&field.left));
        let flipped = field.apply(&ev, action, &case.prefix);
        undo = Some(json!({"flipped": flipped, "text": field.text(), "pending": engine.preedit()}));
    }
    Ok(json!({
        "text": text, "pending": pending, "first_candidate": top, "undo": undo, "expected": expected,
        "previous": previous, "damaged": field.damaged, "category": engine.ctx.app_category,
    }))
}

/// Fingerprint the dictionary inputs, excluding compilation timestamps and
/// paths that differ between fresh profiles on the same machine.
#[cfg(feature = "rime")]
fn dictionary_id(dir: &std::path::Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    for subdir in ["", "cn_dicts", "en_dicts"] {
        let root = dir.join(subdir);
        if !root.is_dir() {
            continue;
        }
        let mut files = std::fs::read_dir(root)?
            .map(|entry| entry.map(|e| e.path()))
            .collect::<std::io::Result<Vec<_>>>()?;
        files.sort();
        for path in files {
            if matches!(
                path.extension().and_then(|s| s.to_str()),
                Some("yaml" | "gram" | "txt")
            ) {
                let mut file = std::fs::File::open(&path)?;
                hash.update(path.strip_prefix(dir)?.to_string_lossy().as_bytes());
                hash.update(file.metadata()?.len().to_le_bytes());
                std::io::copy(&mut file, &mut hash)?;
            }
        }
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn main() -> Result<()> {
    let args = Args::parse();
    let cases: Vec<Case> = serde_json::from_slice(&std::fs::read(&args.file)?)?;
    ensure!(!cases.is_empty(), "empty corpus");
    let mut cfg = ZetaConfig::default();
    cfg.llm.active_profile = "disabled".into();
    cfg.llm.semantic_verifier.enabled = false;
    cfg.general.rime_manual_learning = false;
    #[cfg(feature = "rime")]
    let profile;
    let (pinyin, backend): (Arc<dyn PinyinEngine>, _) = if args.mock_pinyin {
        (
            Arc::new(MockPinyinEngine::default()),
            json!({"name":"mock"}),
        )
    } else {
        #[cfg(feature = "rime")]
        {
            let dir = args
                .rime_dir
                .unwrap_or_else(|| cfg.general.rime_shared_data_dir.clone());
            ensure!(
                dir.join("rime_ice.schema.yaml").is_file(),
                "Rime Ice unavailable. Supply --rime-dir or explicitly select --mock-pinyin"
            );
            profile = tempfile::tempdir()?;
            let rime = zeta_rime::RimePinyinEngine::new(&dir, profile.path(), "rime_ice")?;
            let schema =
                std::fs::read_to_string(profile.path().join("build/rime_ice.schema.yaml"))?;
            let version = schema
                .lines()
                .find_map(|l| l.trim().strip_prefix("rime_version: "));
            let info = json!({
                "name": rime.name(), "schema": rime.schema(),
                "wanxiang": rime.wanxiang_configured(), "librime": version,
                "dictionary_sha256": dictionary_id(&dir)?,
            });
            (Arc::new(rime), info)
        }
        #[cfg(not(feature = "rime"))]
        bail!("build with rime or explicitly select --mock-pinyin");
    };
    let lexicon = Arc::new(EnglishLexicon::new_builtin());
    let mut ids = HashSet::new();
    let mut rows = Vec::new();
    for case in &cases {
        ensure!(
            !case.id.is_empty() && ids.insert(&case.id),
            "missing or duplicate id: {}",
            case.id
        );
        if case.id.starts_with("english.") {
            ensure!(
                case.keys == case.expected
                    && case.popup_keys.is_none()
                    && case.popup_expected.is_none(),
                "{}: English probes require the same verbatim keys in both modes",
                case.id
            );
        }
        ensure!(
            case.previous.is_some()
                == (case.previous_expected.is_some() || case.previous_active.is_some()),
            "{}: focus cases must check the source window",
            case.id
        );
        for expected in std::iter::once(&case.expected).chain(case.popup_expected.iter()) {
            let mut rest = expected.as_str();
            for literal in &case.protect {
                ensure!(!literal.is_empty(), "{}: empty protected literal", case.id);
                rest = rest
                    .split_once(literal)
                    .with_context(|| {
                        format!("{}: missing or out-of-order literal {literal:?}", case.id)
                    })?
                    .1;
            }
        }
        let mut row = json!({"case": case});
        for (mode, name) in [
            (InputMode::StreamReplace, "stream_replace"),
            (InputMode::PreeditPopup, "preedit_popup"),
        ] {
            cfg.general.input_mode = mode;
            let mut engine = ZetaEngine::new_with_lexicon(
                cfg.clone(),
                pinyin.clone(),
                lexicon.clone(),
                Arc::new(MemoryStore::open_in_memory()?),
            );
            row[name] = replay(case, &mut engine, mode).with_context(|| case.id.clone())?;
        }
        rows.push(row);
    }
    serde_json::to_writer(
        std::io::stdout().lock(),
        &json!({"backend": backend, "rows": rows, "version": 1}),
    )?;
    Ok(())
}
