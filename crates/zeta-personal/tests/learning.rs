use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use tempfile::tempdir;
use zeta_engine::{
    Bundle, DecodeInput, Decoder, Lang, LexemeKey, Manifest, PersonalHit, PersonalView, compile,
};
use zeta_personal::{
    Delta, EventId, Learner, LearningEvent,
    LearningSpan::{self, *},
    LearningStore, MiningJob, Snapshot, SqliteStore, VolatileStore,
};

fn key(text: &str, reading: &str) -> LexemeKey {
    LexemeKey::new(
        Lang::Chinese,
        &reading.split_whitespace().collect::<Vec<_>>(),
        text,
    )
    .unwrap()
}

fn name() -> LexemeKey {
    key("林钰墨", "lin yu mo")
}

fn parts() -> Vec<LexemeKey> {
    vec![key("林", "lin"), key("钰", "yu"), key("墨", "mo")]
}

fn contexts() -> Vec<Vec<LexemeKey>> {
    let fixture: Vec<Vec<[String; 2]>> =
        serde_json::from_str(include_str!("fixtures/contexts.json")).unwrap();
    fixture
        .into_iter()
        .map(|row| row.into_iter().map(|[t, r]| key(&t, &r)).collect())
        .collect()
}

// Same synthetic T07 model and frequency scale. The name is OOV.
fn bundle() -> Arc<Bundle> {
    static BUNDLE: OnceLock<Arc<Bundle>> = OnceLock::new();
    BUNDLE
        .get_or_init(|| {
            let dir = tempdir().unwrap();
            let path = |name| dir.path().join(name);
            let words = concat!(
                include_str!("../../zeta-engine/tests/data/lexicon.tsv"),
                "\n和\the\t20\n去\tqu\t20\n上班\tshang ban\t23\n",
                "吕\tlv\t20\n林\tlin\t8\n榆\tyu\t3\n蘑\tmo\t3\n",
                "钰\tyu\t1\n墨\tmo\t1\n",
                "来了\tlai le\t20\n开会\tkai hui\t20\n明天\tming tian\t20\n",
            );
            let pairs = include_str!("../../zeta-engine/tests/data/pairs.tsv");
            let manifest = concat!(
                "[[sources]]\npath='words'\nformat='lexicon'\n",
                "[[sources]]\npath='pairs'\nformat='pairs'\n",
            );
            fs::write(path("words"), words).unwrap();
            fs::write(path("pairs"), pairs).unwrap();
            fs::write(path("manifest"), manifest).unwrap();
            let report =
                compile(&Manifest::load(&path("manifest")).unwrap(), &path("out")).unwrap();
            assert!(report.sources.iter().all(|s| s.rejected.is_empty()));
            Arc::new(Bundle::open(&path("out")).unwrap())
        })
        .clone()
}

fn top(raw: &str, view: &dyn PersonalView) -> String {
    Decoder::new(bundle())
        .decode(&DecodeInput::new(raw), view)
        .remove(0)
        .text
}

fn empty() -> Arc<Snapshot> {
    Arc::new(VolatileStore::new().unwrap().load().unwrap())
}

fn step(l: &mut Learner, delta: Delta) -> Option<MiningJob> {
    assert!(!delta.is_ignored());
    l.accept(delta).unwrap().1
}

fn observe(l: &mut Learner, id: u64, spans: Vec<LearningSpan>) -> Option<MiningJob> {
    let e = LearningEvent::new(EventId(id), l.view(), spans);
    let d = l.observe(&e);
    step(l, d)
}

fn mine(l: &mut Learner, job: MiningJob) {
    let delta = l.finish_mining(job.run());
    step(l, delta);
}

#[test]
fn one_shot() {
    let mut l = Learner::new(empty());
    let pinned = l.view();
    assert_ne!(top("wojiaolinyumo", &*pinned), "我叫林钰墨");
    let event = LearningEvent::new(EventId(1), pinned.clone(), vec![Selected(parts())]);
    let d = l.observe(&event);
    assert!(d.is_strong());
    assert!(l.snapshot().entry(&name()).is_none());
    step(&mut l, d);
    assert!(l.observe(&event).is_ignored());
    assert_eq!(l.snapshot().entry(&name()).unwrap().explicit, 1);
    for part in parts() {
        assert_eq!(l.snapshot().count(&part), 0);
    }
    let view = l.view();
    let best = |raw| top(raw, &*view);
    assert_eq!(best("wojiaolinyumo"), "我叫林钰墨");
    assert_eq!(best("linyumo"), "林钰墨");
    assert_eq!(best("linyumolaile"), "林钰墨来了");
    assert_eq!(best("mingtianlinyumokaihui"), "明天林钰墨开会");
    assert_ne!(top("linyumo", &*pinned), "林钰墨");
}

#[test]
fn contrast() {
    let mut l = Learner::new(empty());
    observe(
        &mut l,
        1,
        vec![
            Default(key("我", "wo")),
            Default(key("叫", "jiao")),
            Selected(vec![key("李想", "li xiang")]),
        ],
    );
    let view = l.view();
    let best = |raw| top(raw, &*view);
    assert_eq!(best("wojiaolixiang"), "我叫李想");
    assert_eq!(best("wohelixiangqushangban"), "我和李想去上班");
    assert_eq!(best("wodelixiang"), "我的理想");
}

#[test]
fn undo() {
    let mut l = Learner::new(empty());
    let prefix = key("叫", "jiao");
    let spans = vec![Default(prefix.clone()), Selected(parts())];
    observe(&mut l, 1, spans.clone());
    let prior = l.snapshot().count(&name());
    observe(&mut l, 2, spans);
    let delta = l.undo(EventId(2));
    step(&mut l, delta);
    let after_undo = l.snapshot().count(&name());
    assert_eq!(after_undo, prior);
    assert_eq!(l.snapshot().pair_entry(&prefix, &name()).unwrap().count, 1);
    assert!(l.undo(EventId(2)).is_ignored());
    let delta = l.undo(EventId(1));
    step(&mut l, delta);
    assert!(l.snapshot().semantic_rows().is_empty());
}

#[test]
fn self_boost() {
    let mut l = Learner::new(empty());
    for (i, row) in contexts().into_iter().enumerate() {
        let job = observe(
            &mut l,
            1 + i as u64,
            row.into_iter().map(Predicted).collect(),
        );
        assert!(job.is_none());
    }
    let promoted_from_own_predictions = l.snapshot().entry(&name()).is_some();
    assert!(!promoted_from_own_predictions);
    assert!(l.snapshot().semantic_rows().is_empty());
}

fn default_spans(row: &[LexemeKey]) -> Vec<LearningSpan> {
    row.iter().cloned().map(Default).collect()
}

fn defaults(l: &mut Learner, id: u64, row: &[LexemeKey]) {
    let job = observe(l, id, default_spans(row)).unwrap();
    mine(l, job);
}

fn evidence(view: &dyn PersonalView, k: &LexemeKey) -> f32 {
    let ids = k
        .reading()
        .iter()
        .map(|s| bundle().syllable(s).unwrap())
        .collect::<Vec<_>>();
    let mut score = None;
    view.visit(&ids, &mut |hit| {
        if let PersonalHit::Word { key, evidence, .. } = hit
            && *key == k
        {
            score = Some(*evidence)
        }
    });
    score.unwrap()
}

#[test]
fn confirmed_group_in_a_sentence_survives_reopen_without_sentence_history() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("personal.db");
    let mut store = SqliteStore::open(&file).unwrap();
    let mut l = Learner::new(Arc::new(store.load().unwrap()));
    let prefix = key("叫", "jiao");
    let suffix = key("来了", "lai le");
    let e = LearningEvent::new(
        EventId(1),
        l.view(),
        vec![
            Default(key("我", "wo")),
            Default(prefix.clone()),
            Selected(parts()),
            Default(suffix.clone()),
        ],
    );
    let d = l.observe(&e);
    let batch = l.accept(d).unwrap().0.unwrap();
    store.apply(&batch).unwrap();
    store.flush().unwrap();
    drop(store);
    let reopened = SqliteStore::open(&file).unwrap().load().unwrap();
    assert_eq!(reopened.semantic_rows(), l.snapshot().semantic_rows());
    assert_eq!(reopened.count(&name()), 1);
    assert_eq!(reopened.entry(&prefix).unwrap().ordinary, 1);
    assert_eq!(reopened.entry(&prefix).unwrap().explicit, 0);
    assert_eq!(reopened.pair_entry(&prefix, &name()).unwrap().count, 1);
    assert_eq!(reopened.pair_entry(&name(), &suffix).unwrap().count, 1);
    assert_eq!(reopened.count(&key("林钰墨来了", "lin yu mo lai le")), 0);
    assert_eq!(top("wojiaolinyumo", &reopened), "我叫林钰墨");
    let data = fs::read(file).unwrap();
    for s in ["我叫林钰墨来了", "wojiaolinyumolaile"] {
        assert!(!data.windows(s.len()).any(|w| w == s.as_bytes()));
    }
}

#[test]
fn changed_suffix_is_local_only_and_literals_break_adjacency() {
    let mut l = Learner::new(empty());
    let p = parts();
    let before = key("叫", "jiao");
    let other = key("来了", "lai le");
    let spans = vec![
        Default(before.clone()),
        Default(p[0].clone()),
        Partial(p[1].clone()),
        Partial(p[2].clone()),
        Break,
        Default(other.clone()),
    ];
    let job = observe(&mut l, 1, spans).unwrap();
    mine(&mut l, job);
    assert!(l.view().pair(&p[0], &p[1]) > 0.);
    assert!(l.view().pair(&p[1], &p[2]) > 0.);
    assert_eq!(l.view().pair(&p[2], &other), 0.);
    assert_eq!(l.snapshot().pair(&p[0], &p[1]), 0.);
    for k in [&p[1], &p[2], &name(), &key("钰墨", "yu mo")] {
        assert_eq!(l.snapshot().count(k), 0);
    }
    let d = l.undo(EventId(1));
    step(&mut l, d);
    assert_eq!(l.view().pair(&p[0], &p[1]), 0.);
    assert_eq!(l.pending_fragments(), 0);
    assert!(
        observe(
            &mut l,
            2,
            vec![Default(before.clone()), Break, Default(other.clone())]
        )
        .is_none()
    );
    assert_eq!(l.snapshot().pair(&before, &other), 0.);
}

#[test]
fn same_sentence_repetition_only_builds_weak_associations() {
    let mut l = Learner::new(empty());
    let rows = contexts();
    for i in 1..=12 {
        defaults(&mut l, i, &rows[0]);
    }
    assert_eq!(l.snapshot().count(&name()), 0);
    assert_eq!(
        l.snapshot().count(&key("林钰墨来了", "lin yu mo lai le")),
        0
    );
    assert_eq!(
        l.snapshot()
            .pair_entry(&parts()[0], &parts()[1])
            .unwrap()
            .count,
        12
    );
    assert!(evidence(&*l.view(), &parts()[0]) <= 1.);
}

#[test]
fn cross_context_mining_selects_stable_cut_and_tracks_all_contributors() {
    let mut l = Learner::new(empty());
    let rows = contexts();
    defaults(&mut l, 1, &rows[0]);
    defaults(&mut l, 2, &rows[1]);
    assert_eq!(l.snapshot().count(&name()), 0);
    defaults(&mut l, 3, &rows[2]);
    assert!(l.snapshot().entry(&name()).unwrap().flags.mined);
    assert_eq!(l.snapshot().entry(&name()).unwrap().ordinary, 1);
    assert_eq!(l.snapshot().entry(&name()).unwrap().explicit, 0);
    assert_eq!(l.snapshot().count(&name()), 1);
    assert_eq!(l.snapshot().count(&key("钰墨", "yu mo")), 0);
    assert_eq!(l.snapshot().count(&key("林钰", "lin yu")), 0);
    let paths = Decoder::new(bundle()).decode(&DecodeInput::new("wojiaolinyumo"), &*l.view());
    assert_eq!(paths[0].text, "我叫林钰墨");
    let mined = name();
    assert!(
        paths[0]
            .segments
            .iter()
            .any(|s| s.key.as_ref() == Some(&mined))
    );
    let undo = l.undo(EventId(1));
    step(&mut l, undo);
    assert_eq!(l.snapshot().count(&name()), 0);
    defaults(&mut l, 4, &rows[0]);
    assert_eq!(l.snapshot().count(&name()), 1);
    let replacement = LearningEvent::new(
        EventId(5),
        l.view(),
        vec![Selected(vec![key("我的", "wo de")])],
    );
    let d = l.replace(EventId(2), &replacement);
    step(&mut l, d);
    assert_eq!(l.snapshot().count(&name()), 0);
    assert_eq!(l.snapshot().count(&key("我的", "wo de")), 1);
}

#[test]
fn old_mined_counts_survive_reopen_and_new_selection_undo() {
    use zeta_personal::{Flags, Mutation};

    // Older stores counted promotions as explicit. Do not reinterpret or
    // reverse the historical count when processing a new confirmed edit.
    let dir = tempdir().unwrap();
    let file = dir.path().join("personal.db");
    {
        let mut store = SqliteStore::open(&file).unwrap();
        let batch = store
            .load()
            .unwrap()
            .meta()
            .batch(vec![Mutation::Word {
                key: name(),
                explicit: 1,
                ordinary: 0,
                last_day: 91,
                flags: Flags {
                    mined: true,
                    ..Flags::default()
                },
            }])
            .unwrap();
        store.apply(&batch).unwrap();
        store.flush().unwrap();
    }
    let mut store = SqliteStore::open(&file).unwrap();
    let mut l = Learner::with_clock(Arc::new(store.load().unwrap()), || 92 * 86_400);
    let event = LearningEvent::new(EventId(1), l.view(), vec![Selected(parts())]);
    let delta = l.observe(&event);
    store.apply(&l.accept(delta).unwrap().0.unwrap()).unwrap();
    assert_eq!(l.snapshot().entry(&name()).unwrap().explicit, 2);
    let delta = l.undo(EventId(1));
    store.apply(&l.accept(delta).unwrap().0.unwrap()).unwrap();
    store.flush().unwrap();
    drop(store);
    let snapshot = SqliteStore::open(&file).unwrap().load().unwrap();
    let old = snapshot.entry(&name()).unwrap();
    assert_eq!((old.explicit, old.ordinary, old.last_day), (1, 0, 91));
    assert!(old.flags.mined);
}

#[test]
fn replace_is_atomic_and_preserves_intervening_history_and_retention() {
    let mut l = Learner::new(empty());
    let a = key("理想", "li xiang");
    let b = key("李想", "li xiang");
    let spans = vec![Default(a.clone()), Selected(vec![b.clone()])];
    observe(&mut l, 1, spans.clone());
    let collect = l.collect(&l.view(), b.clone());
    step(&mut l, collect);
    observe(&mut l, 2, spans);
    let prev_seq = l.snapshot().meta().seq;
    let e = LearningEvent::new(
        EventId(3),
        l.view(),
        vec![Selected(vec![a.clone()]), Default(b.clone())],
    );
    let d = l.replace(EventId(1), &e);
    assert!(d.is_strong());
    assert!(d.mutations().iter().all(|m| !matches!(m,zeta_personal::Mutation::Word{explicit,ordinary,..} if explicit.signum()*ordinary.signum()<0)));
    step(&mut l, d);
    assert_eq!(l.snapshot().meta().seq, prev_seq + 1);
    for k in [&a, &b] {
        let snap = l.snapshot();
        let entry = snap.entry(k).unwrap();
        assert_eq!((entry.ordinary, entry.explicit), (1, 1));
    }
    assert_eq!(l.snapshot().pair_entry(&a, &b).unwrap().count, 2);
    assert!(l.undo(EventId(1)).is_ignored());
    assert!(l.replace(EventId(1), &e).is_ignored());
    for id in [2, 3] {
        let d = l.undo(EventId(id));
        step(&mut l, d);
    }
    assert!(l.snapshot().entry(&b).unwrap().flags.retained);
    assert_eq!(l.snapshot().count(&b), 0);
    assert!(l.snapshot().entry(&a).is_none());
    assert_eq!(l.snapshot().pair(&a, &b), 0.);
}

#[test]
fn thirty_minute_recency_does_not_stack_or_rewrite_history() {
    let clock = Arc::new(AtomicU64::new(86_400));
    let t = clock.clone();
    let mut l = Learner::with_clock(empty(), move || t.load(Ordering::SeqCst));
    let a = key("李想", "li xiang");
    let b = key("理想", "li xiang");
    observe(
        &mut l,
        1,
        vec![Selected(vec![a.clone()]), Default(b.clone())],
    );
    let view = l.view();
    let base = l.snapshot().at_day(1);
    assert_eq!(evidence(&*view, &a), evidence(&base, &a));
    assert_eq!(evidence(&*view, &b), 0.5);
    clock.fetch_add(900, Ordering::SeqCst);
    assert_eq!(evidence(&*l.view(), &b), 0.25);
    assert_eq!(evidence(&*view, &b), 0.5);
    clock.fetch_add(900, Ordering::SeqCst);
    assert_eq!(evidence(&*l.view(), &b), evidence(&base, &b));
    assert!(l.undo(EventId(1)).is_ignored());
    observe(&mut l, 2, vec![Predicted(b.clone())]);
    assert_eq!(l.snapshot().count(&b), 1);
    assert_eq!(evidence(&*l.view(), &b), 0.5);
    let d = l.undo(EventId(2));
    step(&mut l, d);
    assert_eq!(evidence(&*l.view(), &b), evidence(&base, &b));
    assert_eq!(l.snapshot().count(&b), 1);
}

#[test]
fn stale_prepared_delta_cannot_restore_undo_or_overwrite_other_learner() {
    let mut l = Learner::new(empty());
    let old = l.view();
    let e = LearningEvent::new(EventId(2), old.clone(), vec![Selected(parts())]);
    let stale = l.observe(&e);
    let dropped = l.observe(&e);
    drop(dropped);
    assert_eq!(l.snapshot().count(&name()), 0);
    observe(&mut l, 1, vec![Default(key("我", "wo"))]);
    assert!(l.accept(stale).is_err());
    let d = l.observe(&e);
    step(&mut l, d);
    assert_eq!(l.snapshot().count(&name()), 1);
    let mut reopened = Learner::new(l.snapshot());
    let d = l.undo(EventId(2));
    assert!(reopened.accept(d).is_err());
    assert!(reopened.observe(&e).is_ignored());
    assert!(reopened.undo(EventId(2)).is_ignored());
}

#[test]
fn undo_and_forget_invalidate_pending_jobs_and_reteach_does_not_restore_old_work() {
    let mut l = Learner::new(empty());
    let rows = contexts();
    defaults(&mut l, 1, &rows[0]);
    defaults(&mut l, 2, &rows[1]);
    let job = observe(&mut l, 3, default_spans(&rows[2])).unwrap();
    let d = l.undo(EventId(3));
    step(&mut l, d);
    assert!(l.finish_mining(job.run()).is_ignored());
    let job = observe(&mut l, 4, default_spans(&rows[2])).unwrap();
    let old = l.view();
    let d = l.forget(name());
    step(&mut l, d);
    assert!(l.collect(&old, name()).is_ignored());
    observe(&mut l, 5, vec![Default(name())]);
    assert!(l.snapshot().entry(&name()).is_none());
    observe(&mut l, 6, vec![Selected(parts())]);
    mine(&mut l, job);
    assert_eq!(l.snapshot().count(&name()), 1);
    let stale = LearningEvent::new(EventId(7), old, vec![Selected(parts())]);
    assert!(l.observe(&stale).is_ignored());
    let job = observe(&mut l, 8, default_spans(&rows[0])).unwrap();
    let d = l.forget(parts()[1].clone());
    step(&mut l, d);
    assert!(l.finish_mining(job.run()).is_ignored());
    let job = observe(&mut l, 9, default_spans(&rows[2])).unwrap();
    let d = l.clear();
    step(&mut l, d);
    assert!(l.finish_mining(job.run()).is_ignored());
    assert!(l.snapshot().semantic_rows().is_empty());
}

#[test]
fn pause_is_a_fence_and_intentional_long_collection_still_works() {
    let mut l = Learner::new(empty());
    let rows = contexts();
    let job = observe(&mut l, 1, default_spans(&rows[0])).unwrap();
    let first = l.view();
    let d = l.observe(&LearningEvent::new(
        EventId(2),
        first.clone(),
        vec![Selected(parts())],
    ));
    l.set_paused(true);
    assert!(l.accept(d).is_err());
    let paused = l.view();
    let e = LearningEvent::new(EventId(3), paused.clone(), vec![Selected(parts())]);
    assert!(l.observe(&e).is_ignored());
    assert!(l.undo(EventId(1)).is_ignored());
    let long = key(&"青".repeat(29), &["qing"; 29].join(" "));
    let d = l.collect(&paused, long.clone());
    step(&mut l, d);
    assert!(l.collect(&paused, long.clone()).is_ignored());
    assert!(l.snapshot().entry(&long).unwrap().flags.retained);
    assert_eq!(l.snapshot().count(&long), 0);
    l.set_paused(false);
    assert!(l.observe(&e).is_ignored());
    assert!(
        l.observe(&LearningEvent::new(
            EventId(4),
            first,
            vec![Selected(parts())]
        ))
        .is_ignored()
    );
    assert!(l.finish_mining(job.run()).is_ignored());
    assert_eq!(l.snapshot().count(&name()), 0);
    assert_eq!(l.snapshot().count(&parts()[0]), 1);
}

#[test]
fn delayed_preparation_cannot_undo_after_the_window() {
    let clock = Arc::new(AtomicU64::new(100));
    let time = clock.clone();
    let mut l = Learner::with_clock(empty(), move || time.load(Ordering::SeqCst));
    observe(&mut l, 1, vec![Selected(parts())]);
    clock.fetch_add(1799, Ordering::SeqCst);
    let late = l.undo(EventId(1));
    assert!(!late.is_ignored());
    clock.fetch_add(1, Ordering::SeqCst);
    assert!(l.accept(late).is_err());
    assert_eq!(l.snapshot().count(&name()), 1);
}

#[test]
fn recently_evicted_pair_cannot_be_debited_after_recreation() {
    let mut l = Learner::new(empty());
    let left = key("我", "wo");
    let right = |n| key(&"青".repeat(n), &vec!["qing"; n].join(" "));
    let spans = |n| vec![Default(left.clone()), Default(right(n))];
    for i in 1..=17 {
        observe(&mut l, i as u64, spans(i));
    }
    assert!(l.snapshot().pair_entry(&left, &right(17)).is_none());
    let d = l.forget(right(2));
    step(&mut l, d);
    observe(&mut l, 18, spans(17));
    let d = l.undo(EventId(17));
    step(&mut l, d);
    assert_eq!(l.snapshot().pair_entry(&left, &right(17)).unwrap().count, 1);
}

#[test]
fn malformed_groups_and_unaligned_text_are_ignored() {
    let mut l = Learner::new(empty());
    for spans in [
        vec![Selected(vec![])],
        vec![Selected(vec![key("我叫林钰墨", "lin yu mo")])],
        vec![Default(key("我。", "wo jiao"))],
        vec![Break],
        vec![Selected(vec![
            name(),
            LexemeKey::new(Lang::English, &["lv"], "LV").unwrap(),
        ])],
        vec![Default(key("我", "wo")); 513],
    ] {
        let event = LearningEvent::new(EventId(1), l.view(), spans);
        assert!(l.observe(&event).is_ignored());
    }
    assert!(l.snapshot().semantic_rows().is_empty());
}

#[test]
fn bounded_window_discards_old_support_without_undoing_durable_history() {
    let mut l = Learner::new(empty());
    let delayed = observe(&mut l, 1, default_spans(&contexts()[0])).unwrap();
    for n in 2..=257 {
        observe(&mut l, n, vec![Selected(parts())]);
    }
    assert!(l.finish_mining(delayed.run()).is_ignored());
    assert!(l.undo(EventId(1)).is_ignored());
    assert_eq!(l.snapshot().count(&name()), 256);
}

#[test]
fn actual_decoder_sources_gate_independent_automatic_evidence() {
    let mut l = Learner::new(empty());
    let mut decoder = Decoder::new(bundle());
    let decode = |decoder: &mut Decoder, l: &Learner, raw: &str| {
        decoder
            .decode(&DecodeInput::new(raw), &*l.view())
            .remove(0)
            .segments
            .remove(0)
    };
    let cold = decode(&mut decoder, &l, "lixiang");
    assert!(matches!(LearningSpan::automatic(&cold, false), Default(_)));
    observe(&mut l, 1, vec![Selected(parts())]);
    let predicted = decode(&mut decoder, &l, "linyumo");
    assert!(matches!(
        LearningSpan::automatic(&predicted, true),
        Predicted(_)
    ));
    let job = observe(&mut l, 2, vec![LearningSpan::automatic(&predicted, false)]);
    assert!(job.is_none());
    assert_eq!(l.snapshot().count(&name()), 1);
    observe(&mut l, 3, vec![Selected(vec![key("李想", "li xiang")])]);
    let combined = decode(&mut decoder, &l, "lixiang");
    assert!(matches!(
        LearningSpan::automatic(&combined, false),
        Predicted(_)
    ));
    assert!(matches!(
        LearningSpan::automatic(&combined, true),
        Default(_)
    ));
    let raw = decode(&mut decoder, &l, "https://example.test");
    assert!(matches!(LearningSpan::automatic(&raw, false), Break));
}

#[test]
fn explicit_only_skips_mining_and_can_still_undo() {
    let mut l = Learner::new(empty());
    for (i, row) in contexts().into_iter().enumerate() {
        let e = LearningEvent::new(
            EventId(i as u64),
            l.view(),
            row.into_iter().map(Partial).collect(),
        );
        let mut d = l.observe(&e);
        assert!(d.is_strong());
        d.skip_mining();
        assert!(step(&mut l, d).is_none());
    }
    assert_eq!(l.pending_fragments(), 0);
    assert!(l.snapshot().semantic_rows().is_empty());
    let p = parts();
    assert!(l.view().pair(&p[0], &p[1]) > 0.);
    for i in 0..3 {
        let d = l.undo(EventId(i));
        step(&mut l, d);
    }
    assert_eq!(l.view().pair(&p[0], &p[1]), 0.);
}

#[test]
fn guard_legacy_counts_day_and_marker_as_one_transition() {
    use std::collections::BTreeMap;
    use zeta_personal::LegacyCount;
    let mut l = Learner::with_clock(empty(), || 86_400);
    let origin = l.view();
    let keep = key("理想", "li xiang");
    let forgotten = key("李想", "li xiang");
    observe(&mut l, 1, vec![Default(keep.clone())]);
    let d = l.collect(&origin, keep.clone());
    step(&mut l, d);
    let d = l.forget(forgotten.clone());
    step(&mut l, d);
    observe(&mut l, 2, vec![Selected(vec![forgotten.clone()])]);
    let counts = LegacyCount {
        explicit: 8,
        last_day: 10,
    };
    let invalid = BTreeMap::from([(
        keep.clone(),
        LegacyCount {
            explicit: 0,
            ..counts
        },
    )]);
    assert!(l.import_legacy(&origin, &invalid).is_err());
    assert!(!l.snapshot().meta().legacy_suppressed());
    let input = BTreeMap::from([(keep.clone(), counts), (forgotten.clone(), counts)]);
    let d = l.import_legacy(&origin, &input).unwrap();
    assert!(d.is_strong());
    assert_eq!(d.mutations().len(), 2);
    step(&mut l, d);
    assert!(l.snapshot().meta().legacy_imported);
    let snap = l.snapshot();
    let row = snap.entry(&keep).unwrap();
    assert!(row.flags.retained && row.flags.legacy);
    assert_eq!((row.explicit, row.ordinary, row.last_day), (8, 1, 10));
    assert_eq!(snap.count(&forgotten), 1);
    assert!(l.import_legacy(&origin, &input).unwrap().is_ignored());
    let d = l.undo(EventId(1));
    step(&mut l, d);
    assert_eq!(l.snapshot().count(&keep), 8);
}

#[test]
fn supports_from_different_splits_are_not_extended_across_a_constant_neighbor() {
    let mut l = Learner::new(empty());
    let mut rows = contexts();
    rows[0].splice(0..2, [key("林钰", "lin yu")]);
    rows[1].splice(3..5, [key("钰墨", "yu mo")]);
    for (i, row) in rows.iter().enumerate() {
        defaults(&mut l, i as u64, row);
    }
    assert_eq!(l.snapshot().count(&name()), 1);
    assert!(
        !l.snapshot()
            .entry(&key("钰墨", "yu mo"))
            .unwrap()
            .flags
            .mined
    );
    assert!(
        !l.snapshot()
            .entry(&key("林钰", "lin yu"))
            .unwrap()
            .flags
            .mined
    );
}

#[test]
fn bounded_fragments_expire_and_fresh_contexts_cannot_reuse_expired_support() {
    let clock = Arc::new(AtomicU64::new(0));
    let time = clock.clone();
    let mut l = Learner::with_clock(empty(), move || time.load(Ordering::SeqCst));
    let rows = contexts();
    defaults(&mut l, 1, &rows[0]);
    defaults(&mut l, 2, &rows[1]);
    let stale = observe(&mut l, 3, default_spans(&rows[2])).unwrap();
    assert!(l.pending_fragments() > 0);
    clock.store(1800, Ordering::SeqCst);
    l.prune();
    assert_eq!(l.pending_fragments(), 0);
    assert!(l.finish_mining(stale.run()).is_ignored());
    defaults(&mut l, 4, &rows[2]);
    assert_eq!(l.snapshot().count(&name()), 0);
    for i in 0..40 {
        let spans = (0..24)
            .map(|j| {
                let ch = char::from_u32(0x4e00 + i * 24 + j).unwrap();
                Partial(key(&ch.to_string(), "li"))
            })
            .collect();
        let job = observe(&mut l, 5 + u64::from(i), spans).unwrap();
        mine(&mut l, job);
        assert!(l.pending_fragments() <= 4096);
    }
    assert_eq!(l.pending_fragments(), 4096);
}

#[test]
fn changing_prediction_attribution_is_not_a_new_sentence_context() {
    let mut l = Learner::new(empty());
    let left = key("叫", "jiao");
    let right = key("来了", "lai le");
    for (id, (a, b)) in [
        (Default(left.clone()), Default(right.clone())),
        (Predicted(left.clone()), Default(right.clone())),
        (Default(left), Predicted(right)),
    ]
    .into_iter()
    .enumerate()
    {
        let mut spans = vec![a];
        spans.extend(parts().into_iter().map(Partial));
        spans.push(b);
        let job = observe(&mut l, id as u64, spans).unwrap();
        mine(&mut l, job);
    }
    assert_eq!(l.snapshot().count(&name()), 0);
}

#[test]
fn repeated_ambiguous_occurrences_cannot_become_diverse_by_prediction() {
    let mut l = Learner::new(empty());
    let [a, b, _]: [LexemeKey; 3] = parts().try_into().unwrap();
    let ab = key("林钰", "lin yu");
    let row = [a.clone(), b.clone(), a.clone(), b.clone()];
    defaults(&mut l, 1, &row);
    defaults(&mut l, 2, &row);
    let job = observe(
        &mut l,
        3,
        vec![
            Predicted(a.clone()),
            Default(b.clone()),
            Default(a),
            Default(b),
        ],
    )
    .unwrap();
    mine(&mut l, job);
    assert_eq!(l.snapshot().count(&ab), 0);
}

#[test]
fn stronger_shorter_cuts_prevent_promotion_of_accidental_extensions() {
    for short in [0..2, 1..3] {
        let mut l = Learner::new(empty());
        let parts = parts();
        let shorter = &parts[short];
        // One common two-syllable sequence has far more independent
        // support than the three-syllable extension in either direction.
        for i in 0..9 {
            defaults(&mut l, i, shorter);
        }
        for (i, row) in contexts().iter().enumerate() {
            defaults(&mut l, 9 + i as u64, row);
        }
        assert_eq!(l.snapshot().count(&name()), 0);
    }
}

#[test]
fn forget_one_word_preserves_undo_of_other_contributions() {
    let a = key("我", "wo");
    let b = key("李想", "li xiang");
    let c = key("来了", "lai le");
    for replace in [false, true] {
        let mut l = Learner::new(empty());
        observe(&mut l, 1, vec![Selected(vec![b.clone()])]);
        observe(
            &mut l,
            2,
            vec![
                Default(a.clone()),
                Selected(vec![b.clone()]),
                Default(c.clone()),
            ],
        );
        let d = l.forget(a.clone());
        step(&mut l, d);
        assert_eq!(l.snapshot().count(&a), 0);
        assert_eq!(l.snapshot().pair_entry(&b, &c).unwrap().count, 1);
        // Re-teaching the deleted key does not revive the deleted contribution.
        observe(&mut l, 3, vec![Selected(vec![a.clone()])]);
        let d = if replace {
            let e = LearningEvent::new(EventId(4), l.view(), vec![Selected(parts())]);
            l.replace(EventId(2), &e)
        } else {
            l.undo(EventId(2))
        };
        step(&mut l, d);
        assert_eq!(l.snapshot().count(&a), 1);
        assert_eq!(l.snapshot().count(&b), 1);
        assert_eq!(l.snapshot().count(&c), 0);
        assert_eq!(l.snapshot().pair(&b, &c), 0.);
        assert_eq!(l.snapshot().count(&name()), u64::from(replace));
    }
}

#[test]
fn old_word_and_pair_recency_restored_after_undo_and_sqlite_reopen() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("undo.db");
    let mut store = SqliteStore::open(&file).unwrap();
    let clock = Arc::new(AtomicU64::new(86_400));
    let now = clock.clone();
    let mut l = Learner::with_clock(Arc::new(store.load().unwrap()), move || {
        now.load(Ordering::SeqCst)
    });
    let left = key("叫", "jiao");
    let right = key("李想", "li xiang");
    let spans = vec![Default(left.clone()), Selected(vec![right.clone()])];
    let commit = |l: &mut Learner, store: &mut SqliteStore, d: Delta| {
        let batch = l.accept(d).unwrap().0.unwrap();
        let receipt = store.apply(&batch).unwrap();
        assert_eq!(store.apply(&batch).unwrap(), receipt);
    };
    let d = l.observe(&LearningEvent::new(EventId(1), l.view(), spans.clone()));
    commit(&mut l, &mut store, d);
    clock.store(91 * 86_400, Ordering::SeqCst);
    let old = l.view();
    assert_eq!(evidence(&*old, &right), 2.);
    assert_eq!(old.pair(&left, &right), 0.125);
    for i in 2..=3 {
        let d = l.observe(&LearningEvent::new(EventId(i), l.view(), spans.clone()));
        commit(&mut l, &mut store, d);
    }
    let d = l.undo(EventId(2));
    commit(&mut l, &mut store, d);
    assert_eq!(l.snapshot().entry(&right).unwrap().last_day, 91);
    assert_eq!(l.snapshot().pair_entry(&left, &right).unwrap().last_day, 91);
    let d = l.undo(EventId(3));
    commit(&mut l, &mut store, d);
    assert_eq!(evidence(&*l.view(), &right), evidence(&*old, &right));
    assert_eq!(l.view().pair(&left, &right), old.pair(&left, &right));
    store.flush().unwrap();
    drop(store);
    let reopened = SqliteStore::open(&file).unwrap().load().unwrap().at_day(91);
    assert_eq!(evidence(&reopened, &right), evidence(&*old, &right));
    assert_eq!(reopened.pair(&left, &right), old.pair(&left, &right));
    assert_eq!(reopened.entry(&left).unwrap().last_day, 1);
}

#[test]
fn partial_suffix_reranks_locally_in_the_decoder_without_global_promotion() {
    let mut l = Learner::new(empty());
    let p = parts();
    let before = l.view();
    assert_eq!(top("wojiaolinyumo", &*before), "我叫林榆蘑");
    let job = observe(
        &mut l,
        1,
        vec![
            Default(p[0].clone()),
            Partial(p[1].clone()),
            Partial(p[2].clone()),
        ],
    )
    .unwrap();
    mine(&mut l, job);
    assert_eq!(top("wojiaolinyumo", &*l.view()), "我叫林钰墨");
    assert_eq!(top("wodeyumo", &*l.view()), top("wodeyumo", &*before));
    assert_eq!(top("yumo", &*l.view()), top("yumo", &*before));
    assert_eq!(l.snapshot().count(&name()), 0);
    assert_eq!(l.snapshot().count(&key("钰墨", "yu mo")), 0);
    let d = l.undo(EventId(1));
    step(&mut l, d);
    assert_eq!(top("wojiaolinyumo", &*l.view()), "我叫林榆蘑");
}

#[test]
fn cross_midnight_replacement_preserves_and_reverses_the_latest_word_and_link_day() {
    let clock = Arc::new(AtomicU64::new(86_400));
    let now = clock.clone();
    let mut l = Learner::with_clock(empty(), move || now.load(Ordering::SeqCst));
    let left = key("叫", "jiao");
    let right = key("李想", "li xiang");
    let spans = vec![Default(left.clone()), Selected(vec![right.clone()])];
    observe(&mut l, 1, spans.clone());
    clock.store(91 * 86_400 - 1, Ordering::SeqCst);
    observe(&mut l, 2, spans.clone());
    let check = |l: &Learner, expected| {
        let view = l.snapshot();
        assert_eq!(view.entry(&left).unwrap().last_day, expected);
        assert_eq!(view.entry(&right).unwrap().last_day, expected);
        assert_eq!(view.pair_entry(&left, &right).unwrap().last_day, expected);
    };
    check(&l, 90);
    clock.fetch_add(2, Ordering::SeqCst);
    observe(&mut l, 3, spans.clone());
    check(&l, 91);
    let d = l.undo(EventId(3));
    step(&mut l, d);
    check(&l, 90);
    let mut replacement = spans;
    replacement.push(Selected(vec![key("来了", "lai le")]));
    let e = LearningEvent::new(EventId(4), l.view(), replacement);
    let d = l.replace(EventId(2), &e);
    step(&mut l, d);
    check(&l, 91);
    let d = l.undo(EventId(4));
    step(&mut l, d);
    check(&l, 1);
}

#[test]
fn expired_contribution_survives_later_undo() {
    let clock = Arc::new(AtomicU64::new(86_400));
    let now = clock.clone();
    let mut l = Learner::with_clock(empty(), move || now.load(Ordering::SeqCst));
    let left = key("叫", "jiao");
    let right = key("李想", "li xiang");
    let spans = vec![Default(left.clone()), Selected(vec![right.clone()])];
    observe(&mut l, 1, spans.clone());
    clock.store(91 * 86_400 - 90, Ordering::SeqCst);
    observe(&mut l, 2, spans.clone());
    clock.store(91 * 86_400 + 1, Ordering::SeqCst);
    observe(&mut l, 3, spans);
    clock.fetch_add(1750, Ordering::SeqCst);
    let d = l.undo(EventId(3));
    step(&mut l, d);
    assert!(l.undo(EventId(2)).is_ignored());
    let snapshot = l.snapshot();
    assert_eq!(snapshot.count(&right), 2);
    assert_eq!(snapshot.entry(&right).unwrap().last_day, 90);
    assert_eq!(snapshot.pair_entry(&left, &right).unwrap().last_day, 90);
}

#[test]
fn known_shorter_lexemes_compete_on_recent_independent_usage() {
    for shorter in [key("林钰", "lin yu"), key("钰墨", "yu mo")] {
        let mut l = Learner::new(empty());
        for i in 0..9 {
            observe(&mut l, i, vec![Default(shorter.clone())]);
        }
        for (i, row) in contexts().iter().enumerate() {
            defaults(&mut l, 9 + i as u64, row);
        }
        assert_eq!(l.snapshot().count(&name()), 0);
    }
}

#[test]
fn undo_after_weaker_cut_becomes_stronger() {
    for short in [key("林钰", "lin yu"), key("钰墨", "yu mo")] {
        let mut l = Learner::with_clock(empty(), || 91 * 86_400);
        for id in 0..6 {
            observe(&mut l, id, vec![Default(short.clone())]);
        }
        let rows = contexts();
        for (i, row) in rows.iter().enumerate() {
            defaults(&mut l, 6 + i as u64, row);
        }
        assert_eq!(l.snapshot().count(&name()), 0);
        defaults(&mut l, 9, &rows[0]);
        assert_eq!(l.snapshot().count(&name()), 1);
        let d = l.undo(EventId(9));
        step(&mut l, d);
        assert_eq!(l.snapshot().count(&name()), 0);
        assert_eq!(l.snapshot().count(&short), 6);
        // The surviving support remains usable for later independent input.
        defaults(&mut l, 10, &rows[0]);
        assert_eq!(l.snapshot().count(&name()), 1);
    }
}

#[test]
fn undo_of_promoted_word_after_older_legacy_count() {
    use std::collections::BTreeMap;
    use zeta_personal::LegacyCount;
    for contributor in 0..3 {
        let mut l = Learner::with_clock(empty(), || 91 * 86_400);
        for (i, row) in contexts().iter().enumerate() {
            defaults(&mut l, i as u64, row);
        }
        assert_eq!(l.snapshot().count(&name()), 1);
        let imported = BTreeMap::from([(
            name(),
            LegacyCount {
                explicit: 1,
                last_day: 1,
            },
        )]);
        let d = l.import_legacy(&l.view(), &imported).unwrap();
        step(&mut l, d);
        assert_eq!(l.snapshot().count(&name()), 2);
        let d = l.undo(EventId(contributor));
        step(&mut l, d);
        let snapshot = l.snapshot();
        let surviving = snapshot.entry(&name()).unwrap();
        assert_eq!(surviving.explicit, 1);
        assert!(surviving.flags.legacy);
        assert_eq!(surviving.last_day, 1);
        assert_eq!(evidence(&*l.view(), &name()), 2.);
    }
}

#[test]
fn mined_and_later_selected_usage_can_be_undone_in_either_order() {
    use std::collections::BTreeMap;
    use zeta_personal::LegacyCount;

    for (first, second, expected) in [(3, 1, 91), (1, 3, 92)] {
        let clock = Arc::new(AtomicU64::new(92 * 86_400 - 1));
        let now = clock.clone();
        let mut l = Learner::with_clock(empty(), move || now.load(Ordering::SeqCst));
        for (id, row) in contexts().iter().enumerate() {
            defaults(&mut l, id as u64, row);
        }
        let imported = BTreeMap::from([(
            name(),
            LegacyCount {
                explicit: 1,
                last_day: 1,
            },
        )]);
        let d = l.import_legacy(&l.view(), &imported).unwrap();
        step(&mut l, d);
        clock.fetch_add(2, Ordering::SeqCst);
        observe(&mut l, 3, vec![Selected(parts())]);
        assert_eq!(l.snapshot().count(&name()), 3);
        let d = l.undo(EventId(first));
        step(&mut l, d);
        assert_eq!(l.snapshot().count(&name()), 2);
        assert_eq!(l.snapshot().entry(&name()).unwrap().last_day, expected);
        let d = l.undo(EventId(second));
        step(&mut l, d);
        assert_eq!(l.snapshot().count(&name()), 1);
        assert_eq!(l.snapshot().entry(&name()).unwrap().last_day, 1);
    }
}

#[test]
fn expired_mining_proof_preserves_the_promotion_day_on_later_undo() {
    let clock = Arc::new(AtomicU64::new(92 * 86_400 - 100));
    let now = clock.clone();
    let mut l = Learner::with_clock(empty(), move || now.load(Ordering::SeqCst));
    for (id, row) in contexts().iter().enumerate() {
        defaults(&mut l, id as u64, row);
    }
    clock.fetch_add(101, Ordering::SeqCst);
    observe(&mut l, 3, vec![Selected(parts())]);
    clock.fetch_add(1750, Ordering::SeqCst);
    l.prune();
    assert!(l.undo(EventId(2)).is_ignored());
    assert_eq!(l.pending_fragments(), 0);
    let d = l.undo(EventId(3));
    step(&mut l, d);
    assert_eq!(l.snapshot().count(&name()), 1);
    assert_eq!(l.snapshot().entry(&name()).unwrap().last_day, 91);
}

// This adapter deliberately implements only the original query contract.
struct Direct<'a>(&'a dyn PersonalView);

impl PersonalView for Direct<'_> {
    fn version(&self) -> u64 {
        self.0.version()
    }

    fn snapshot_id(&self) -> Option<zeta_engine::SnapshotId> {
        self.0.snapshot_id()
    }

    fn visit(&self, prefix: &[zeta_engine::SyllableId], emit: &mut dyn FnMut(&PersonalHit)) {
        self.0.visit(prefix, emit)
    }

    fn pair(&self, left: &LexemeKey, right: &LexemeKey) -> f32 {
        self.0.pair(left, right)
    }
}

fn pair_scores(view: &dyn PersonalView, left: &LexemeKey) -> Option<Vec<(LexemeKey, f32)>> {
    let mut scores = Vec::new();
    view.visit_pairs(left, &mut |k, v| scores.push((k.clone(), v)))
        .then_some(scores)
}

fn check_pair_paths(view: &dyn PersonalView, raw: &str) {
    let mut input = DecodeInput::new(raw);
    input.limit = 128;
    let paths = Decoder::new(bundle()).decode(&input, view);
    let expected = Decoder::new(bundle()).decode(&input, &Direct(view));
    assert_eq!(paths, expected);
    assert!(paths.iter().any(|p| !p.is_literal()));
    for (a, b) in paths.iter().zip(expected) {
        assert_eq!(a.score.to_bits(), b.score.to_bits());
        for (s, t) in a.segments.iter().zip(&b.segments) {
            assert_eq!(s.personal_score.to_bits(), t.personal_score.to_bits());
        }
    }
}

#[test]
fn transient_pair_lookup_equivalence() {
    let clock = Arc::new(AtomicU64::new(86_400));
    let now = clock.clone();
    let mut l = Learner::with_clock(empty(), move || now.load(Ordering::Relaxed));
    let [left, right, last]: [_; 3] = parts().try_into().unwrap();
    let partial = || {
        vec![
            Default(left.clone()),
            Partial(right.clone()),
            Partial(last.clone()),
        ]
    };
    observe(&mut l, 1, partial());
    let pinned = l.view();
    assert_eq!(pinned.snapshot().pair(&left, &right), 0.);
    assert_eq!(pinned.pair(&left, &right), 2.5);
    assert_eq!(pinned.pair(&right, &last), 1.);
    assert!(pair_scores(&*pinned, &left).is_none());
    assert!(pair_scores(&*pinned, &right).is_none());
    check_pair_paths(&*pinned, "linyumo");
    assert_eq!(top("linyumo", &*pinned), "林钰墨");

    let delta = l.undo(EventId(1));
    step(&mut l, delta);
    assert!(pair_scores(&*l.view(), &left).unwrap().is_empty());
    check_pair_paths(&*l.view(), "linyumo");

    observe(
        &mut l,
        2,
        vec![Default(left.clone()), Default(right.clone())],
    );
    let durable = l.view();
    let score = durable.pair(&left, &right);
    assert_eq!(score, 1.);
    assert_eq!(
        &*pair_scores(&*durable, &left).unwrap(),
        &[(right.clone(), score)]
    );
    observe(&mut l, 3, partial());
    assert_eq!(l.view().pair(&left, &right), 2.5);
    assert!(pair_scores(&*l.view(), &left).is_none());
    check_pair_paths(&*l.view(), "linyumo");
    clock.fetch_add(1800, Ordering::Relaxed);
    l.prune();
    assert_eq!(l.view().pair(&left, &right), score);
    assert_eq!(
        pair_scores(&*l.view(), &left),
        pair_scores(&*durable, &left)
    );
    check_pair_paths(&*l.view(), "linyumo");
    let mapped = durable.snapshot().remap(|s| bundle().syllable(s)).unwrap();
    assert_eq!(pair_scores(&mapped, &left), pair_scores(&*durable, &left));
    check_pair_paths(&mapped, "linyumo");

    observe(&mut l, 4, partial());
    let delta = l.forget(right.clone());
    step(&mut l, delta);
    assert_eq!(l.view().pair(&left, &right), 0.);
    check_pair_paths(&*l.view(), "linyumo");
    let delta = l.clear();
    step(&mut l, delta);
    assert!(pair_scores(&*l.view(), &left).unwrap().is_empty());
    check_pair_paths(&*l.view(), "linyumo");
    assert_eq!(pinned.pair(&left, &right), 2.5);
    check_pair_paths(&*pinned, "linyumo");
}

#[test]
fn uniform_overlap_pair_lookup_equivalence() {
    use zeta_personal::{Entry, MAX_OUTGOING, Meta, Pair, Row, STORE_FORMAT};

    let keys: Vec<_> = include_str!("../../zeta-engine/tests/data/lexicon.tsv")
        .lines()
        .filter(|s| !s.starts_with('#'))
        .map(|s| {
            let mut fields = s.split('\t');
            key(fields.next().unwrap(), fields.next().unwrap())
        })
        .collect();
    assert!(keys.len() > MAX_OUTGOING);
    let words = keys.iter().map(|k| {
        Row::Word(Entry {
            key: k.clone(),
            ordinary: 2,
            explicit: 0,
            last_day: 1,
            version: 1,
            flags: std::default::Default::default(),
        })
    });
    let pairs = keys.iter().flat_map(|left| {
        keys.iter()
            .filter(move |k| *k != left)
            .take(MAX_OUTGOING)
            .map(move |right| {
                Row::Pair(Pair {
                    left: left.clone(),
                    right: right.clone(),
                    count: 7,
                    last_day: 1,
                })
            })
    });
    let meta = Meta {
        format: STORE_FORMAT,
        store_id: [5; 16],
        generation: 0,
        seq: 1,
        legacy_imported: false,
    };
    let snapshot = Snapshot::from_rows(meta, Some([7; 32]), words.chain(pairs))
        .unwrap()
        .at_day(1);
    for day in [1, 61] {
        let view = Learner::with_clock(Arc::new(snapshot.clone()), move || day * 86400).view();
        for left in &keys {
            let scores = pair_scores(&*view, left).unwrap();
            assert_eq!(scores.len(), MAX_OUTGOING);
            assert_eq!(view.pair(left, left), 0.);
            for (right, value) in scores.iter() {
                assert_eq!(value.to_bits(), view.pair(left, right).to_bits());
                assert_eq!(*value, if day == 1 { 3. } else { 0.75 });
            }
        }
        for raw in [
            "wojiaolixiang",
            "womenyaozuodao",
            "wo'wo",
            "chuxing",
            "yinhang",
            "xi'an",
        ] {
            check_pair_paths(&*view, raw);
        }
    }
}
