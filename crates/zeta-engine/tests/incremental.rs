use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use tempfile::tempdir;
use zeta_engine::{
    Bundle, Correction, DecodeInput, Decoder, EmptyView, FixedSpan, Lang, LexemeKey, LiteralSpan,
    Manifest, PersonalHit, PersonalView, SegmentSource, SnapshotId, SyllableId, compile,
};

fn fixture(words: &str) -> Arc<Bundle> {
    let dir = tempdir().unwrap();
    let path = |name| dir.path().join(name);
    fs::write(path("words"), words).unwrap();
    fs::write(
        path("manifest"),
        "[[sources]]\npath='words'\nformat='lexicon'\n",
    )
    .unwrap();
    let report = compile(&Manifest::load(&path("manifest")).unwrap(), &path("out")).unwrap();
    assert!(report.sources.iter().all(|s| s.rejected.is_empty()));
    Arc::new(Bundle::open(&path("out")).unwrap())
}

fn bundle() -> Arc<Bundle> {
    static BUNDLE: OnceLock<Arc<Bundle>> = OnceLock::new();
    BUNDLE
        .get_or_init(|| {
            let mut words = concat!(
                include_str!("data/lexicon.tsv"),
                "\n",
                "查看\tcha kan\t90\n日志\tri zhi\t88\n上传到\tshang chuan dao\t66\n",
                "吕\tlv\t10\n北京\tbei jing\t100\n京\tjing\t25\n上\tshang\t33\n山\tshan\t27\n",
                "个\tge\t60\n青\tqing\t1\n",
            )
            .to_owned();
            words.push_str(&format!(
                "{}\t{}\t10\n",
                "青".repeat(29),
                ["qing"; 29].join(" ")
            ));
            fixture(&words)
        })
        .clone()
}

fn best(raw: &str) -> String {
    Decoder::new(bundle())
        .update(&DecodeInput::new(raw), &EmptyView)
        .remove(0)
        .text
}

#[test]
fn prefix_equivalence() {
    let mut decoder = Decoder::new(bundle());
    for raw in [
        "womenyaozuodao",
        "LÜwo",
        "xi'an",
        "chakanlogrizhi",
        "beijign",
        &"qing".repeat(29),
        "getLog",
        "shangchuandaoGithub",
        "chakanv1.2.3，rizhi",
    ] {
        let mut input = DecodeInput::new("");
        let mut incremental_trace = Vec::new();
        let mut cold_trace = Vec::new();
        for ch in raw.chars().map(Some).chain(raw.chars().map(|_| None)) {
            match ch {
                Some(c) => input.raw.push(c),
                None => {
                    input.raw.pop();
                }
            }
            incremental_trace.push(decoder.update(&input, &EmptyView));
            cold_trace.push(Decoder::new(bundle()).decode(&input, &EmptyView));
        }
        assert_eq!(incremental_trace, cold_trace);
    }
    assert_eq!(best(&"qing".repeat(29)), "青".repeat(29));
}

#[test]
fn mixed() {
    assert_eq!(best("chakanlogrizhi"), "查看 log 日志");
}

#[test]
fn code_safe() {
    assert_eq!(best("getUserName"), "getUserName");
}

fn key(text: &str, reading: &[&str]) -> LexemeKey {
    LexemeKey::new(Lang::Chinese, reading, text).unwrap()
}

#[test]
fn ambiguous_prefixes_and_manual_reselection() {
    let mut d = Decoder::new(bundle());
    let mut input = DecodeInput::new("xian");
    let paths = d.update(&input, &EmptyView);
    for text in ["先", "西安"] {
        assert!(paths.iter().any(|p| p.text == text));
    }
    for text in ["希", "西", "昔"] {
        input.fixed = vec![FixedSpan {
            keys: 0..2,
            key: key(text, &["xi"]),
        }];
        let paths = d.update(&input, &EmptyView);
        assert_eq!(paths, Decoder::new(bundle()).decode(&input, &EmptyView));
        assert_eq!(paths[0].text, format!("{text}安"));
        assert_eq!(paths[0].segments[0].source, SegmentSource::Fixed);
        assert_eq!(paths[0].segments[0].keys, 0..2);
    }
    input.fixed.clear();
    assert_eq!(d.update(&input, &EmptyView), paths);
}

#[test]
fn one_edit_only_with_original_spans() {
    for (raw, class) in [
        ("beijng", Correction::Missing),
        ("beijiing", Correction::Extra),
        ("beijung", Correction::Adjacent),
        ("beijign", Correction::Transposed),
        ("beijin", Correction::Fuzzy),
    ] {
        let paths = Decoder::new(bundle()).update(&DecodeInput::new(raw), &EmptyView);
        assert_eq!(paths[0].text, "北京", "{raw} {paths:?}");
        let s = &paths[0].segments[0];
        assert_eq!(s.keys, 0..raw.len());
        assert_eq!(s.correction, Some(class));
        assert_eq!(s.key.as_ref().unwrap().reading(), ["bei", "jing"]);
        assert_eq!(paths.last().unwrap().text, raw);
    }
    assert_eq!(best("biejingwo"), "北京我");
    assert_ne!(best("biejign"), "北京");
    assert_ne!(best("be'ijing"), "北京");
}

#[test]
fn paging_retains_exact_raw_and_displaced_corrections() {
    let b = fixture("陈\tchen\t1\n程\tcheng\t1000000\n成\tcheng\t900000\n城\tcheng\t800000\n");
    let mut decoder = Decoder::new(b);
    let mut input = DecodeInput::new("chen");
    for limit in [0, 1, 2, 3, 9] {
        input.limit = limit;
        let first = decoder.update(&input, &EmptyView);
        let pages = decoder.update_with_tail(&input, &EmptyView, usize::MAX);
        assert!(pages.starts_with(&first));
        if limit < 2 {
            assert_eq!(pages, first);
            continue;
        }
        assert!(first.last().unwrap().is_literal());
        assert!(
            first
                .iter()
                .any(|p| p.text == "陈" && p.segments[0].correction.is_none())
        );
        assert_eq!(pages.len(), 5);
        assert_eq!(
            pages
                .iter()
                .filter(|p| p.segments[0].correction.is_some())
                .map(|p| p.text.as_str())
                .collect::<Vec<_>>(),
            ["程", "成", "城"]
        );
        assert_eq!(decoder.update(&input, &EmptyView), first);
    }
}

#[test]
fn preserve_exact_and_raw() {
    let mut input = DecodeInput::new("shan");
    input.limit = 3;
    let paths = Decoder::new(bundle()).update(&input, &EmptyView);
    assert_eq!(paths[0].text, "山");
    assert_eq!(paths[1].text, "上");
    assert_eq!(paths[2].text, "shan");
    assert!(paths[2].is_literal());
    input.raw = "wo".repeat(300);
    let paths = Decoder::new(bundle()).update(&input, &EmptyView);
    assert_eq!(paths.len(), 1);
    assert_eq!(paths[0].text, input.raw);
}

fn literal(keys: std::ops::Range<usize>, text: &str) -> LiteralSpan {
    LiteralSpan {
        keys,
        text: text.into(),
        language_prior: 0.,
        passthrough: false,
    }
}

#[test]
fn technical_terms_versions_and_local_punctuation() {
    assert_eq!(best("shangchuandaoGithub"), "上传到 Github");
    assert_eq!(best("chakanLOG，rizhi"), "查看 LOG，日志");
    assert_eq!(best("chakanv1.2.3rizhi"), "查看 v1.2.3 日志");
    for raw in [
        "https://wo.io/wo?x=1",
        "wo@wo.cn",
        "getLogValue",
        "getLog",
        "wo_wo",
        "wo.example.org",
        "v1.2.3",
    ] {
        let paths = Decoder::new(bundle()).update(&DecodeInput::new(raw), &EmptyView);
        assert_eq!(paths.len(), 1, "{raw}");
        assert_eq!(paths[0].text, raw);
        assert!(paths[0].is_literal());
    }
}

#[test]
fn literals_change_at_the_same_revision() {
    let mut input = DecodeInput::new("chakanfoorizhi");
    input.literals = vec![literal(6..9, "Foo")];
    let mut d = Decoder::new(bundle());
    let paths = d.update(&input, &EmptyView);
    assert_eq!(paths[0].text, "查看 Foo 日志");
    assert_eq!(paths[0].segments[1].keys, 6..9);
    assert!(paths[0].segments[1].key.is_none());
    input.literals[0].text = "FOO".into();
    assert_eq!(d.update(&input, &EmptyView)[0].text, "查看 FOO 日志");
    input.literals[0].passthrough = true;
    assert_eq!(d.update(&input, &EmptyView)[0].text, "查看 foo 日志");
    input.auto_space_cjk_latin = false;
    assert_eq!(d.update(&input, &EmptyView)[0].text, "查看foo日志");
    input.raw = "wowo".into();
    input.literals = vec![LiteralSpan {
        passthrough: true,
        ..literal(0..2, "wrong")
    }];
    let paths = d.update(&input, &EmptyView);
    assert!(
        paths
            .iter()
            .all(|p| p.is_literal() || p.text.starts_with("wo"))
    );
    assert_eq!(paths[0].text, "wo我");
}

#[test]
fn literal_prior_and_invalid_boundaries() {
    let mut d = Decoder::new(bundle());
    let mut input = DecodeInput::new("wo");
    input.literals.push(literal(0..2, "WO"));
    assert_eq!(d.update(&input, &EmptyView)[0].text, "WO");
    input.literals[0].language_prior = -50.;
    assert_eq!(d.update(&input, &EmptyView)[0].text, "我");
    input.literals[0].language_prior = f32::NAN;
    assert!(d.update(&input, &EmptyView)[0].is_literal());
    for range in [1..2, 3..100, 0..0] {
        let mut input = DecodeInput::new("lü");
        input.literals = vec![literal(range, "Y")];
        assert!(d.update(&input, &EmptyView)[0].is_literal());
    }
}

struct View {
    id: Option<SnapshotId>,
    word: LexemeKey,
    version: u64,
    visits: AtomicUsize,
}

impl PersonalView for View {
    fn snapshot_id(&self) -> Option<SnapshotId> {
        self.id
    }
    fn version(&self) -> u64 {
        self.version
    }
    fn visit(&self, prefix: &[SyllableId], emit: &mut dyn FnMut(&PersonalHit)) {
        self.visits.fetch_add(1, Ordering::Relaxed);
        let mut ids = self
            .word
            .reading()
            .iter()
            .map(|s| bundle().syllable(s).unwrap());
        if prefix.iter().all(|id| Some(*id) == ids.next()) {
            if ids.next().is_some() {
                emit(&PersonalHit::Prefix { reading: prefix });
            } else {
                emit(&PersonalHit::Word {
                    key: &self.word,
                    evidence: 4.,
                    has_children: false,
                });
            }
        }
    }
    fn pair(&self, _: &LexemeKey, _: &LexemeKey) -> f32 {
        0.
    }
}

#[test]
fn reuses_prefixes_and_invalidates_context() {
    let mut view = View {
        id: Some(SnapshotId::new()),
        word: key("蒸蒸日上", &["zheng", "zheng", "ri", "shang"]),
        version: 1,
        visits: AtomicUsize::new(0),
    };
    let mut d = Decoder::new(bundle());
    let mut input = DecodeInput::new("wozhengzhengrishang");
    assert_eq!(d.update(&input, &view)[0].text, "我蒸蒸日上");
    let cold = view.visits.swap(0, Ordering::Relaxed);
    input.raw.pop();
    d.update(&input, &view);
    assert_eq!(view.visits.load(Ordering::Relaxed), 0);
    input.raw.push('g');
    assert_eq!(d.update(&input, &view)[0].text, "我蒸蒸日上");
    assert!(view.visits.load(Ordering::Relaxed) < cold);
    view.word = key("铮铮日上", &["zheng", "zheng", "ri", "shang"]);
    view.version += 1;
    assert_eq!(d.update(&input, &view)[0].text, "我铮铮日上");
    input.language = Lang::English;
    input.previous = Some(key("我", &["wo"]));
    input.limit = 2;
    let paths = d.update(&input, &view);
    assert_eq!(paths, Decoder::new(bundle()).decode(&input, &view));
    assert_eq!(paths.len(), 2);
}

#[test]
fn english_lexical_surface_does_not_duplicate_raw() {
    let view = View {
        id: Some(SnapshotId::new()),
        word: LexemeKey::new(Lang::English, &["ku", "li"], "kuli").unwrap(),
        version: 1,
        visits: AtomicUsize::new(0),
    };
    let paths = Decoder::new(bundle()).update(&DecodeInput::new("kuli"), &view);
    assert_eq!(paths.iter().filter(|p| p.text == "kuli").count(), 1);
    assert!(paths[0].is_literal());
}

#[test]
fn protected_url_in_mixed_context() {
    for token in [
        "https://wo.io/wo?q=wo",
        "wo@wo.cn",
        "getUserName",
        "a_b",
        "v1.2.3",
    ] {
        let mut input = DecodeInput::new(format!("chakan{token}rizhi"));
        input.literals = vec![LiteralSpan {
            passthrough: true,
            ..literal(6..6 + token.len(), "ignored")
        }];
        let paths = Decoder::new(bundle()).update(&input, &EmptyView);
        assert_eq!(paths[0].text, format!("查看 {token} 日志"));
        assert_eq!(paths[0].segments[1].text, token);
        assert!(paths[0].segments[1].key.is_none());
    }
}

#[test]
fn reset_and_equal_version_snapshot_replacement() {
    let make_view = |text| View {
        id: Some(SnapshotId::new()),
        word: key(text, &["zhen", "zhen"]),
        version: 2,
        visits: AtomicUsize::new(0),
    };
    let a = make_view("珍珍");
    let b = make_view("真真");
    let mut d = Decoder::new(bundle());
    let input = DecodeInput::new("zhenzhen");
    assert_eq!(d.update(&input, &a)[0].text, "珍珍");
    assert_eq!(d.update(&input, &b)[0].text, "真真");
    d.reset();
    b.visits.store(0, Ordering::Relaxed);
    assert_eq!(d.update(&input, &b)[0].text, "真真");
    assert!(b.visits.load(Ordering::Relaxed) > 0);
}

#[test]
fn fixed_and_literal_ranges_cannot_be_crossed_by_corrections() {
    let mut input = DecodeInput::new("xianbeijign");
    input.fixed = vec![FixedSpan {
        keys: 0..2,
        key: key("希", &["xi"]),
    }];
    let mut d = Decoder::new(bundle());
    let paths = d.update(&input, &EmptyView);
    assert_eq!(paths[0].text, "希安北京");
    assert!(paths.iter().filter(|p| !p.is_literal()).all(|p| {
        p.segments[0].source == SegmentSource::Fixed && p.segments[0].correction.is_none()
    }));
    input.literals.push(LiteralSpan {
        passthrough: true,
        ..literal(0..4, "")
    });
    assert!(d.update(&input, &EmptyView)[0].is_literal());
    input.fixed.clear();
    assert_eq!(d.update(&input, &EmptyView)[0].text, "xian 北京");
}

#[test]
fn many_possible_corrections_never_displace_an_exact_long_word() {
    // Stress a dense personal trie in which every reading can still extend.
    struct Dense;
    impl PersonalView for Dense {
        fn version(&self) -> u64 {
            1
        }
        fn visit(&self, prefix: &[SyllableId], emit: &mut dyn FnMut(&PersonalHit)) {
            if prefix.len() < 30 {
                emit(&PersonalHit::Prefix { reading: prefix });
            }
        }
        fn pair(&self, _: &LexemeKey, _: &LexemeKey) -> f32 {
            0.
        }
    }
    let input = DecodeInput::new("qing".repeat(29));
    let paths = Decoder::new(bundle()).update(&input, &Dense);
    assert_eq!(paths[0].text, "青".repeat(29));
    assert!(paths[0].segments[0].correction.is_none());
    assert_eq!(paths.last().unwrap().text, input.raw);
}

#[test]
fn in_place_snapshot_replacement_must_invalidate() {
    let make_view = |text| View {
        id: Some(SnapshotId::new()),
        word: key(text, &["zhen", "zhen"]),
        version: 7,
        visits: AtomicUsize::new(0),
    };
    let mut view = Box::new(make_view("珍珍"));
    let mut d = Decoder::new(bundle());
    let input = DecodeInput::new("zhenzhen");
    assert_eq!(d.update(&input, &*view)[0].text, "珍珍");
    *view = make_view("真真");
    assert_eq!(d.update(&input, &*view)[0].text, "真真");
}

fn protected_quote(raw: &str, fixed: bool, expected: &str, edit: Option<Correction>) {
    let mut d = Decoder::new(bundle());
    let mut input = DecodeInput::new(raw);
    d.update(&input, &EmptyView);
    input.literals.push(LiteralSpan {
        passthrough: true,
        ..literal(2..3, "")
    });
    if fixed {
        input.fixed.push(FixedSpan {
            keys: 3..5,
            key: key("案", &["an"]),
        });
    }
    let paths = d.update(&input, &EmptyView);
    assert_eq!(paths[0].text, expected);
    assert_eq!(paths, d.decode(&input, &EmptyView));
    for path in paths.iter().filter(|p| !p.is_literal()) {
        assert_eq!(path.segments[1].text, "'");
        assert_eq!(path.segments[1].keys, 2..3);
        assert_eq!(path.segments[2].keys.start, 3);
    }
    assert_eq!(paths[0].segments[2].correction, edit);
    if fixed {
        assert_eq!(paths[0].segments[2].source, SegmentSource::Fixed);
    }
}

#[test]
fn protected_quote_precedes_exact_word() {
    protected_quote("xi'an", false, "西'安", None);
}

#[test]
fn protected_quote_precedes_corrected_word() {
    protected_quote("xi'na", false, "西'安", Some(Correction::Transposed));
}

#[test]
fn protected_quote_precedes_fixed_word() {
    protected_quote("xi'an", true, "西'案", None);
}

#[test]
fn exact_reading_survives_a_stronger_corrected_homograph() {
    let b = fixture("陈\tchen\t1\n陈\tcheng\t1000000\n我\two\t42\n");
    let mut d = Decoder::new(b);
    for (raw, expected) in [
        ("chen", "陈"),
        ("wochen", "我陈"),
        ("chenwo", "陈我"),
        ("wochenlog", "我陈 log"),
        ("logchenwo", "log 陈我"),
    ] {
        for limit in [1, 2, 9] {
            let mut input = DecodeInput::new(raw);
            input.limit = limit;
            let paths = d.update(&input, &EmptyView);
            assert_eq!(paths.iter().filter(|p| p.text == expected).count(), 1);
            let segment = paths
                .iter()
                .find(|p| p.text == expected)
                .unwrap()
                .segments
                .iter()
                .find(|s| s.text == "陈")
                .unwrap();
            assert_eq!(segment.key.as_ref().unwrap().reading(), ["chen"]);
            assert_eq!(segment.correction, None);
        }
    }
}

#[test]
fn keep_latin_identifiers_intact_unless_explicitly_interpreted() {
    let mut d = Decoder::new(bundle());
    for raw in ["getLog", "gitLog", "gitCodeReview"] {
        let paths = d.update(&DecodeInput::new(raw), &EmptyView);
        assert_eq!(paths.len(), 1, "{raw}");
        assert_eq!(paths[0].text, raw);
        assert!(paths[0].is_literal());
    }
    let mut input = DecodeInput::new("gitLog");
    input.literals.push(literal(0..6, "git log"));
    assert_eq!(d.update(&input, &EmptyView)[0].text, "git log");
    assert_eq!(best("shangchuandaoGithub"), "上传到 Github");
}

#[test]
fn unknown_snapshot_identity_disables_reuse() {
    let mut view = View {
        id: None,
        word: key("珍珍", &["zhen", "zhen"]),
        version: 6,
        visits: AtomicUsize::new(0),
    };
    let mut d = Decoder::new(bundle());
    let input = DecodeInput::new("zhenzhen");
    assert_eq!(d.update(&input, &view)[0].text, "珍珍");
    view.word = key("真真", &["zhen", "zhen"]);
    assert_eq!(d.update(&input, &view)[0].text, "真真");
}

#[test]
fn snapshot_identity_is_process_unique() {
    let id = SnapshotId::new();
    assert_ne!(id.get(), 0);
    assert_ne!(id, SnapshotId::default());
    assert_ne!(Some(id), EmptyView.snapshot_id());
}

#[test]
fn leading_quote_must_be_explicitly_protected() {
    let mut d = Decoder::new(bundle());
    let mut input = DecodeInput::new("'an");
    input.fixed.push(FixedSpan {
        keys: 1..3,
        key: key("案", &["an"]),
    });
    assert!(d.update(&input, &EmptyView)[0].is_literal());
    input.literals.push(LiteralSpan {
        passthrough: true,
        ..literal(0..1, "")
    });
    assert_eq!(d.update(&input, &EmptyView)[0].text, "'案");
    input.literals.clear();
    assert!(d.update(&input, &EmptyView)[0].is_literal());
}

struct PairView {
    base: View,
    left: LexemeKey,
    scores: Vec<(LexemeKey, f32)>,
    complete: bool,
    lookups: AtomicUsize,
    hits: AtomicUsize,
}

impl PersonalView for PairView {
    fn version(&self) -> u64 {
        self.base.version()
    }

    fn snapshot_id(&self) -> Option<SnapshotId> {
        self.base.snapshot_id()
    }

    fn visit(&self, prefix: &[SyllableId], emit: &mut dyn FnMut(&PersonalHit)) {
        self.base.visit(prefix, emit)
    }

    fn pair(&self, left: &LexemeKey, right: &LexemeKey) -> f32 {
        self.lookups.fetch_add(1, Ordering::Relaxed);
        if left == &self.left
            && let Some((_, score)) = self.scores.iter().find(|(k, _)| k == right)
        {
            self.hits.fetch_add(1, Ordering::Relaxed);
            *score
        } else {
            0.
        }
    }

    fn visit_pairs(&self, left: &LexemeKey, emit: &mut dyn FnMut(&LexemeKey, f32)) -> bool {
        if left == &self.left {
            for (key, score) in &self.scores {
                emit(key, *score);
                if !self.complete {
                    return false;
                }
            }
        }
        true
    }
}

// Keep the default unknown bucket, exercising the original per-transition lookup.
struct Direct<'a>(&'a dyn PersonalView);

impl PersonalView for Direct<'_> {
    fn version(&self) -> u64 {
        self.0.version()
    }

    fn snapshot_id(&self) -> Option<SnapshotId> {
        self.0.snapshot_id()
    }

    fn visit(&self, prefix: &[SyllableId], emit: &mut dyn FnMut(&PersonalHit)) {
        self.0.visit(prefix, emit)
    }

    fn pair(&self, left: &LexemeKey, right: &LexemeKey) -> f32 {
        self.0.pair(left, right)
    }
}

fn assert_paths(actual: &[zeta_engine::PathCandidate], expected: &[zeta_engine::PathCandidate]) {
    assert_eq!(actual, expected);
    for (a, b) in actual.iter().zip(expected) {
        assert_eq!(a.score.to_bits(), b.score.to_bits());
        for (s, t) in a.segments.iter().zip(&b.segments) {
            assert_eq!(s.personal_score.to_bits(), t.personal_score.to_bits());
        }
    }
}

fn pair_view() -> PairView {
    PairView {
        base: View {
            id: Some(SnapshotId::new()),
            word: key("珍珍", &["zhen", "zhen"]),
            version: 1,
            visits: AtomicUsize::new(0),
        },
        left: key("我", &["wo"]),
        complete: true,
        scores: vec![
            (key("行", &["hang"]), 1.25),
            (key("行", &["xing"]), 5.),
            (key("珍珍", &["zhen", "zhen"]), 2.),
            (key("北京", &["bei", "jing"]), 1.5),
            (key("叫", &["jiao"]), f32::NAN),
            (key("安", &["an"]), -1.),
        ],
        lookups: AtomicUsize::new(0),
        hits: AtomicUsize::new(0),
    }
}

#[test]
fn pair_lookup_equivalence() {
    let mut actual = Decoder::new(bundle());
    let mut direct = Decoder::new(bundle());
    let v = pair_view();
    let mut check = |input: &DecodeInput, view: &PairView| {
        let paths = actual.update(input, view);
        assert_paths(&paths, &direct.update(input, &Direct(view)));
        assert_paths(&paths, &Decoder::new(bundle()).decode(input, &Direct(view)));
        paths
    };
    for (raw, evidence) in [
        ("wohang", 1.25),
        ("woxing", 3.),
        ("wojiao", 0.),
        ("wo'an", 0.),
        ("woyao", 0.),
    ] {
        let mut input = DecodeInput::new("");
        for ch in raw.chars() {
            input.raw.push(ch);
            check(&input, &v);
        }
        let paths = check(&input, &v);
        assert_eq!(paths[0].segments[1].personal_score, evidence);
        input.raw.pop();
        check(&input, &v);
    }
    let paths = check(&DecodeInput::new("wozhenzhen"), &v);
    assert_eq!(paths[0].segments[1].source, SegmentSource::Personal);
    let paths = check(&DecodeInput::new("wobeijign"), &v);
    assert!(paths[0].segments[1].correction.is_some());
    assert_eq!(paths[0].segments[1].personal_score, 1.5);
    for (raw, left) in [
        ("zhenzhenxing", v.base.word.clone()),
        ("beijignxing", key("北京", &["bei", "jing"])),
    ] {
        let paths = check(
            &DecodeInput::new(raw),
            &PairView {
                left,
                ..pair_view()
            },
        );
        assert_eq!(paths[0].segments[1].personal_score, 3.);
    }
    let mut mixed = DecodeInput::new("woFOOxing");
    mixed.literals.push(literal(2..5, "FOO"));
    assert_eq!(check(&mixed, &v)[0].segments[2].personal_score, 0.);
    let mut input = DecodeInput::new("wohang");
    input.fixed.push(FixedSpan {
        keys: 0..2,
        key: v.left.clone(),
    });
    assert_eq!(check(&input, &v)[0].segments[1].personal_score, 1.25);
    input.fixed.clear();
    input.language = Lang::English;
    check(&input, &v);
    let mut next = pair_view();
    next.scores.clear();
    assert_eq!(check(&input, &next)[0].segments[1].personal_score, 0.);
    input.previous = Some(v.left.clone());
    input.raw = "xing".into();
    assert_eq!(check(&input, &v)[0].segments[0].personal_score, 3.);

    actual.reset();
    let input = DecodeInput::new("wohang");
    v.lookups.store(0, Ordering::Relaxed);
    v.hits.store(0, Ordering::Relaxed);
    let expected = direct.decode(&input, &Direct(&v));
    assert!(v.hits.load(Ordering::Relaxed) > 0);
    assert!(v.lookups.swap(0, Ordering::Relaxed) > 0);
    assert_paths(&actual.update(&input, &v), &expected);
    assert_eq!(v.lookups.load(Ordering::Relaxed), 0);
}

#[test]
fn incomplete_or_oversized_pair_lookup_falls_back_without_truncation() {
    let mut oversized = pair_view();
    oversized
        .scores
        .insert(1, (key(&"我".repeat(4096), &["wo"]), 2.));
    let incomplete = PairView {
        complete: false,
        ..pair_view()
    };
    for v in [incomplete, oversized] {
        let input = DecodeInput::new("woxing");
        let paths = Decoder::new(bundle()).decode(&input, &v);
        assert!(v.hits.load(Ordering::Relaxed) > 0);
        assert_paths(&paths, &Decoder::new(bundle()).decode(&input, &Direct(&v)));
        assert_eq!(paths[0].segments[1].personal_score, 3.);
    }
}
