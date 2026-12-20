use std::fs;
use std::sync::{Arc, OnceLock};

use tempfile::tempdir;
use zeta_engine::{
    Bundle, DecodeInput, Decoder, EmptyView, FixedSpan, Lang, LexemeKey, Manifest, PathCandidate,
    PersonalHit, PersonalView, SegmentSource, SyllableId, compile,
};

fn key(text: &str, reading: &str) -> LexemeKey {
    LexemeKey::new(
        Lang::Chinese,
        &reading.split_whitespace().collect::<Vec<_>>(),
        text,
    )
    .unwrap()
}

fn build(words: &str, pairs: &str) -> Arc<Bundle> {
    let dir = tempdir().unwrap();
    let path = |name| dir.path().join(name);
    fs::write(path("words"), words).unwrap();
    fs::write(path("pairs"), pairs).unwrap();
    fs::write(
        path("manifest"),
        "[[sources]]\npath='words'\nformat='lexicon'\n[[sources]]\npath='pairs'\nformat='pairs'\n",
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
            build(
                concat!(
                    include_str!("data/lexicon.tsv"),
                    "\n和\the\t20\n去\tqu\t20\n上班\tshang ban\t23\n",
                    "吕\tlv\t20\n林\tlin\t8\n榆\tyu\t3\n蘑\tmo\t1\n",
                ),
                include_str!("data/pairs.tsv"),
            )
        })
        .clone()
}

#[derive(Default)]
struct Profile {
    words: Vec<(Vec<SyllableId>, LexemeKey, f32)>,
    pairs: Vec<(LexemeKey, LexemeKey, f32)>,
}

impl Profile {
    fn add(&mut self, k: LexemeKey, evidence: f32) {
        let ids = k
            .reading()
            .iter()
            .map(|s| bundle().syllable(s).unwrap())
            .collect();
        self.words.push((ids, k, evidence));
    }
}

impl PersonalView for Profile {
    fn version(&self) -> u64 {
        1
    }

    fn visit(&self, prefix: &[SyllableId], emit: &mut dyn FnMut(&PersonalHit)) {
        let has_children = self
            .words
            .iter()
            .any(|(ids, _, _)| ids.starts_with(prefix) && ids.len() > prefix.len());
        let mut matched = false;
        for (ids, key, evidence) in &self.words {
            if ids == prefix {
                matched = true;
                emit(&PersonalHit::Word {
                    key,
                    evidence: *evidence,
                    has_children,
                });
            }
        }
        if !matched && has_children {
            emit(&PersonalHit::Prefix { reading: prefix });
        }
    }

    fn pair(&self, left: &LexemeKey, right: &LexemeKey) -> f32 {
        self.pairs
            .iter()
            .find(|(l, r, _)| l == left && r == right)
            .map_or(0., |(_, _, s)| *s)
    }
}

fn decode(raw: &str, view: &dyn PersonalView) -> Vec<PathCandidate> {
    Decoder::new(bundle()).decode(&DecodeInput::new(raw), view)
}

#[test]
fn separator() {
    let paths = |raw: &str| {
        decode(raw, &EmptyView)
            .into_iter()
            .filter(|p| !p.is_literal())
            .map(|p| {
                let reading = p
                    .segments
                    .iter()
                    .flat_map(|s| {
                        assert_eq!(s.correction, None);
                        s.key.as_ref().unwrap().reading().iter().copied()
                    })
                    .collect::<Vec<_>>();
                (p.text, reading)
            })
            .collect::<Vec<_>>()
    };
    let unseparated = paths("xian");
    let split = ("西安".to_owned(), vec!["xi", "an"]);
    assert!(unseparated.contains(&("先".to_owned(), vec!["xian"])));
    assert!(unseparated.contains(&split));
    for raw in ["xi'an", "XI'AN"] {
        assert_eq!(paths(raw), std::slice::from_ref(&split));
    }
}

#[test]
fn long_term() {
    let mut view = Profile::default();
    view.add(key("林钰墨青杉社", "lin yu mo qing shan she"), 4.);
    let top = |raw: &str| decode(raw, &view).remove(0).text;
    assert!(top("wojiaolinyumoqingshanshe").contains("林钰墨青杉社"));
}

#[test]
fn coverage() {
    for raw in [
        "womenyaozuodao",
        "xian",
        "xi'an",
        "LÜwo",
        "wo🚄",
        "wo'",
        "wo''an",
    ] {
        let paths = decode(raw, &EmptyView);
        assert!(!paths.is_empty());
        assert!(paths.iter().any(|p| p.is_literal() && p.text == raw));
        for path in paths {
            let mut offset = 0;
            for segment in &path.segments {
                assert!(segment.keys.end > segment.keys.start);
                let gap = &raw[offset..segment.keys.start];
                assert!(gap.is_empty() || (offset > 0 && gap == "'"));
                offset = segment.keys.end;
            }
            assert_eq!(offset, raw.len());
        }
    }
    assert_eq!(decode("womenyaozuodao", &EmptyView)[0].text, "我们要做到");
    assert_eq!(decode("LÜwo", &EmptyView)[0].text, "吕我");
    assert!(decode("wo🚄", &EmptyView)[0].is_literal());
}

#[test]
fn personal_prefixes_at_every_position() {
    let mut view = Profile::default();
    let syllables = ["lin", "yu", "mo", "qing", "shan", "she", "li"];
    let mut words = Vec::new();
    for n in 4..=7 {
        let surface = "林钰墨青杉社里".chars().take(n).collect::<String>();
        words.push(key(&surface, &syllables[..n].join(" ")));
    }
    words.push(key(&"青".repeat(29), &["qing"; 29].join(" ")));
    for k in &words {
        view.add(k.clone(), 4.);
    }
    for k in &words {
        let raw = k.reading().concat();
        for (before, after, l, r) in [
            ("", "qu", "", "去"),
            ("wo", "qu", "我", "去"),
            ("wo", "", "我", ""),
        ] {
            let paths = decode(&format!("{before}{raw}{after}"), &view);
            let top = &paths[0];
            assert_eq!(top.text, format!("{l}{}{r}", k.text()));
            let word = top
                .segments
                .iter()
                .find(|s| s.key.as_ref() == Some(k))
                .unwrap();
            assert_eq!(word.source, SegmentSource::Personal);
            assert_eq!(word.keys, before.len()..before.len() + raw.len());
        }
    }
}

#[test]
fn long_base_prefix_without_terminals() {
    let readings = ["shan"; 29];
    let b = build(
        &format!("{}\t{}\t10\n", "山".repeat(29), readings.join(" ")),
        "",
    );
    let mut d = Decoder::new(b);
    let paths = d.decode(&DecodeInput::new(readings.join("'")), &EmptyView);
    assert_eq!(paths[0].text, "山".repeat(29));
    assert_eq!(paths[0].segments.len(), 1);
}

#[test]
fn shared_personal_evidence_and_context() {
    let mut view = Profile::default();
    view.add(key("李想", "li xiang"), 4.);
    for (raw, expected) in [
        ("wojiaolixiang", "我叫李想"),
        ("wohelixiangqushangban", "我和李想去上班"),
        ("wodelixiang", "我的理想"),
    ] {
        let paths = decode(raw, &view);
        assert_eq!(paths[0].text, expected);
        let promoted: Vec<_> = paths.iter().filter(|p| p.text.contains("李想")).collect();
        assert_eq!(promoted.len(), 1);
        assert!(
            promoted[0]
                .segments
                .iter()
                .any(|s| s.source == SegmentSource::Combined && s.personal_score > 0.)
        );
    }
    let mut d = Decoder::new(bundle());
    let mut input = DecodeInput::new("lixiang");
    input.previous = Some(key("我的", "wo de"));
    assert_eq!(d.decode(&input, &view)[0].text, "理想");
    input.previous = Some(key("叫", "jiao"));
    assert_eq!(d.decode(&input, &view)[0].text, "李想");
    view.words[0].2 = 1e30;
    assert_eq!(decode("wodelixiang", &view)[0].text, "我的理想");
}

#[test]
fn pair_context_and_polyphones() {
    let mut view = Profile::default();
    view.add(key("李想", "li xiang"), 2.);
    view.pairs
        .push((key("行", "hang"), key("李想", "li xiang"), 2.));
    for (reading, expected) in [("hang", "行李想"), ("xing", "行理想")] {
        let paths = decode(&format!("{reading}lixiang"), &view);
        assert_eq!(paths[0].text, expected);
        assert_eq!(
            paths[0].segments[0].key.as_ref().unwrap().reading(),
            &[reading]
        );
    }
}

#[test]
fn fixed_spans_stop_words_and_preserve_manual_selection() {
    let mut d = Decoder::new(bundle());
    for (raw, range) in [("yinhang", 3..7), ("yin'hang", 4..8)] {
        let mut input = DecodeInput::new(raw);
        let selected = key("航", "hang");
        input.fixed.push(FixedSpan {
            keys: range.clone(),
            key: selected.clone(),
        });
        let paths = d.decode(&input, &EmptyView);
        assert_eq!(paths[0].text, "银航");
        for p in paths.iter().filter(|p| !p.is_literal()) {
            assert_eq!(p.segments.len(), 2);
            let fixed = &p.segments[1];
            assert_eq!(fixed.key.as_ref(), Some(&selected));
            assert_eq!(fixed.keys, range);
            assert_eq!(fixed.source, SegmentSource::Fixed);
        }
        input.fixed[0].key = key("行", "xing");
        assert!(d.decode(&input, &EmptyView)[0].is_literal());
    }
    let mut input = DecodeInput::new("wojiaoqu");
    let span = FixedSpan {
        keys: 2..6,
        key: key("教", "jiao"),
    };
    input.fixed.push(span.clone());
    assert_eq!(d.decode(&input, &EmptyView)[0].text, "我教去");
    input.fixed.push(span);
    assert!(d.decode(&input, &EmptyView)[0].is_literal());
}

#[test]
fn manual_prefixes_have_their_own_limit() {
    let b = bundle();
    let d = Decoder::new(b.clone());
    let ids: Vec<_> = ["wo", "men", "yao"]
        .iter()
        .map(|s| b.syllable(s).unwrap())
        .collect();
    assert_eq!(d.prefixes(&ids, 1), [key("我们", "wo men")]);
    assert_eq!(
        d.prefixes(&ids, 2),
        [key("我们", "wo men"), key("我", "wo")]
    );
    assert!(d.prefixes(&ids, 0).is_empty());
    assert!(d.prefixes(&[], 5).is_empty());
    assert!(
        decode("womenyao", &EmptyView)
            .iter()
            .all(|p| p.text != "我们")
    );
}

#[test]
fn ranked_paths_match_exhaustive_small_graph() {
    // Two possibilities for each single syllable, plus a joint word.
    let b = build("啊\ta\t2\n阿\ta\t1\n安安\ta a\t1\n", "阿\ta\t啊\ta\t6\n");
    let mut d = Decoder::new(b.clone());
    let mut input = DecodeInput::new("aaa");
    input.limit = 20;
    let mut expected = vec![];
    for (left, right) in [
        ("安安", "啊"),
        ("安安", "阿"),
        ("啊", "安安"),
        ("阿", "安安"),
    ] {
        expected.push(vec![left, right]);
    }
    for i in 0..8 {
        let word = |bit| if i & (1 << bit) == 0 { "啊" } else { "阿" };
        expected.push(vec![word(0), word(1), word(2)]);
    }
    let mut scores: Vec<_> = expected
        .into_iter()
        .map(|terms| {
            let keys: Vec<_> = terms
                .iter()
                .map(|s| key(s, if *s == "安安" { "a a" } else { "a" }))
                .collect();
            let ids: Vec<_> = keys.iter().map(|k| b.word_id(k).unwrap()).collect();
            let model = b.model();
            let score = model.log_prob(None, ids[0])
                + ids
                    .windows(2)
                    .map(|w| model.log_prob(Some(w[0]), w[1]) - 0.25)
                    .sum::<f32>();
            (score, keys)
        })
        .collect();
    scores.sort_by(|(a, x), (b, y)| b.total_cmp(a).then(x.len().cmp(&y.len())).then(x.cmp(y)));
    let paths = d.decode(&input, &EmptyView);
    assert_eq!(paths.len(), scores.len() + 1);
    for (actual, (score, keys)) in paths.iter().zip(scores) {
        assert!((actual.score - score).abs() < 1e-5);
        assert_eq!(
            actual
                .segments
                .iter()
                .map(|s| s.key.as_ref().unwrap())
                .collect::<Vec<_>>(),
            keys.iter().collect::<Vec<_>>()
        );
    }
}

#[test]
fn tie_break_order_limit_and_session_isolation() {
    let b = bundle();
    let mut a = Decoder::new(b.clone());
    let mut b = Decoder::new(b);
    let mut view = Profile::default();
    for surface in ["祖", "组", "阻", "足", "族", "租"] {
        view.add(key(surface, "zu"), 1.);
    }
    let mut input = DecodeInput::new("zu");
    input.limit = 4;
    let paths = a.decode(&input, &view);
    assert_eq!(paths.len(), 4);
    assert!(paths.last().unwrap().is_literal());
    let mut sorted = view
        .words
        .iter()
        .map(|(_, k, _)| k.text())
        .collect::<Vec<_>>();
    sorted.sort();
    assert_eq!(
        paths[..3]
            .iter()
            .map(|p| p.text.as_str())
            .collect::<Vec<_>>(),
        sorted[..3]
    );
    assert!(b.decode(&input, &EmptyView)[0].is_literal());
    view.words.reverse();
    assert_eq!(paths, a.decode(&input, &view));
    input.limit = 1;
    assert_eq!(a.decode(&input, &view), paths[..1]);
    input.limit = 0;
    assert!(a.decode(&input, &view).is_empty());
    assert!(a.decode(&DecodeInput::new(""), &EmptyView).is_empty());
    let long = "wo".repeat(20_000);
    assert_eq!(a.decode(&DecodeInput::new(&long), &EmptyView)[0].text, long);
}

#[test]
fn strong_evidence_bridges_frequency_scales_but_respects_context() {
    // The same preference must work with add-one smoothing in both a tiny
    // synthetic dictionary and one with large imported token counts.
    for mass in [100, 100_000, 1_000_000] {
        let rows = format!("我叫\two jiao\t{mass}\n理想\tli xiang\t{mass}\n我的\two de\t{mass}\n");
        let b = build(&rows, "我的\two de\t理想\tli xiang\t22\n");
        let mut d = Decoder::new(b);
        let mut profile = Profile::default();
        profile.add(key("李想", "li xiang"), 1.);
        let name = DecodeInput::new("wojiaolixiang");
        let ordinary = DecodeInput::new("wodelixiang");
        assert_eq!(d.decode(&name, &profile)[0].text, "我叫理想");
        profile.words[0].2 = 4.;
        assert_eq!(d.decode(&name, &profile)[0].text, "我叫李想");
        assert_eq!(d.decode(&ordinary, &profile)[0].text, "我的理想");
    }
}

#[test]
fn language_prior_can_break_a_homophone_tie() {
    let mut view = Profile::default();
    let english = LexemeKey::new(Lang::English, &["ku", "li"], "Kuli").unwrap();
    let chinese = key("库里", "ku li");
    view.add(chinese.clone(), 1.);
    view.add(english.clone(), 1.);
    let mut d = Decoder::new(bundle());
    let mut input = DecodeInput::new("kuli");
    assert_eq!(
        d.decode(&input, &view)[0].segments[0].key.as_ref(),
        Some(&chinese)
    );
    input.language = Lang::English;
    assert_eq!(
        d.decode(&input, &view)[0].segments[0].key.as_ref(),
        Some(&english)
    );
}

#[test]
fn deep_selection_and_equal_score_stability() {
    let mut view = Profile::default();
    for i in 0..50 {
        view.add(key(&format!("甲{i:02}"), "jia"), 1.);
    }
    let mut input = DecodeInput::new("jiajia");
    input.limit = 51;
    let mut d = Decoder::new(bundle());
    let results = d.decode(&input, &view);
    for (i, path) in results[..50].iter().enumerate() {
        assert_eq!(path.text, format!("甲00甲{i:02}"));
    }
    assert!(results[50].is_literal());
    view.words.reverse();
    assert_eq!(d.decode(&input, &view), results);
}

#[test]
fn invalid_utf8_selection_and_bad_evidence_are_safe() {
    let mut input = DecodeInput::new("lü");
    input.fixed.push(FixedSpan {
        keys: 0..2,
        key: key("吕", "lv"),
    });
    assert!(Decoder::new(bundle()).decode(&input, &EmptyView)[0].is_literal());
    let mut view = Profile::default();
    view.add(key("李想", "li xiang"), f32::NAN);
    view.pairs
        .push((key("叫", "jiao"), key("李想", "li xiang"), f32::INFINITY));
    let paths = decode("wojiaolixiang", &view);
    assert_eq!(paths[0].text, "我叫理想");
    assert!(paths.iter().all(|p| p.score.is_finite()));
}

#[test]
fn stale_personal_numbering_cannot_change_a_reading() {
    let mut view = Profile::default();
    view.add(key("形", "xing"), 4.);
    view.words[0].0 = vec![bundle().syllable("hang").unwrap()];
    let paths = decode("hang", &view);
    assert!(
        paths
            .iter()
            .flat_map(|p| &p.segments)
            .filter_map(|s| s.key.as_ref())
            .all(|key| key.reading() == ["hang"])
    );
    assert_eq!(paths[0].text, "行");
    assert_eq!(paths[0].segments[0].source, SegmentSource::Base);
}
