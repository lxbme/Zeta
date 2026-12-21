use zeta_personal::{
    EmptyView, KeyError, Lang, LexemeKey, PersonalHit, PersonalView, SYLLABLES, SyllableId,
};

fn key(reading: &str, text: &str) -> LexemeKey {
    LexemeKey::new(Lang::Chinese, &[reading], text).unwrap()
}

#[test]
fn reading_identity() {
    assert_ne!(key("hang", "行"), key("xing", "行"));
}

#[test]
fn umlaut() {
    assert_eq!(key("lü", "吕"), key("lv", "吕"));
    let name = LexemeKey::new(Lang::Chinese, &["LÜ", "Yun"], "吕云").unwrap();
    assert_eq!(name.lang(), Lang::Chinese);
    assert_eq!(name.reading(), ["lv", "yun"]);
    assert_eq!(name.text(), "吕云");
}

#[test]
fn identity_includes_surface_language_and_syllable_boundaries() {
    assert_ne!(key("li", "李"), key("li", "里"));
    assert_ne!(
        key("ai", "AI"),
        LexemeKey::new(Lang::English, &["ai"], "AI").unwrap()
    );
    let split = |reading: &[&str]| LexemeKey::new(Lang::Chinese, reading, "丙安").unwrap();
    assert_ne!(split(&["bing", "an"]), split(&["bin", "gan"]));
}

#[test]
fn rejects_missing_or_unknown_syllables_and_invalid_text() {
    assert_eq!(
        LexemeKey::new(Lang::Chinese, &[], "行"),
        Err(KeyError::EmptyReading)
    );
    for invalid in ["", "?", "nihao", "ni'hao", "ZZ"] {
        assert_eq!(
            LexemeKey::new(Lang::Chinese, &["wo", invalid], "我好"),
            Err(KeyError::InvalidSyllable { index: 1 })
        );
    }
    for text in ["", " ", "行\n", "\0"] {
        assert_eq!(
            LexemeKey::new(Lang::Chinese, &["hang"], text),
            Err(KeyError::InvalidText)
        );
    }
}

#[test]
fn syllable_table_is_strictly_sorted_and_searchable() {
    assert_eq!(SYLLABLES.len(), 416);
    for (index, spelling) in SYLLABLES.iter().enumerate() {
        assert_eq!(SYLLABLES.binary_search(spelling), Ok(index));
        assert_eq!(key(spelling, "字").reading(), [*spelling]);
    }
    assert!(SYLLABLES.windows(2).all(|pair| pair[0] < pair[1]));
}

#[test]
fn empty_view() {
    let view: &dyn PersonalView = &EmptyView;
    assert_eq!(view.version(), 0);
    view.visit(&[], &mut |_| panic!("unexpected root hit"));
    view.visit(&[SyllableId(7)], &mut |_| panic!("unexpected hit"));
    assert_eq!(view.pair(&key("yin", "银"), &key("hang", "行")), 0.0);
}

#[test]
fn exact_word_can_also_be_a_prefix() {
    let word = key("yin", "银");
    let hit = PersonalHit::Word {
        key: &word,
        evidence: 1.0,
        has_children: true,
    };
    assert_eq!(hit.key(), Some(&word));
    assert!(hit.has_children());
}

#[test]
fn prefix_only() {
    const YIN: SyllableId = SyllableId(7);
    const HANG: SyllableId = SyllableId(2);

    struct Fixture(LexemeKey);
    impl PersonalView for Fixture {
        fn version(&self) -> u64 {
            1
        }

        fn visit(&self, prefix: &[SyllableId], emit: &mut dyn FnMut(&PersonalHit)) {
            match prefix {
                [YIN] => emit(&PersonalHit::Prefix { reading: prefix }),
                [YIN, HANG] => emit(&PersonalHit::Word {
                    key: &self.0,
                    evidence: 1.5,
                    has_children: false,
                }),
                _ => {}
            }
        }

        fn pair(&self, _: &LexemeKey, _: &LexemeKey) -> f32 {
            0.0
        }
    }

    let word = LexemeKey::new(Lang::Chinese, &["yin", "hang"], "银行").unwrap();
    let view: &dyn PersonalView = &Fixture(word.clone());
    let mut visits = 0;
    view.visit(&[YIN], &mut |hit| {
        assert_eq!(*hit, PersonalHit::Prefix { reading: &[YIN] });
        assert!(hit.has_children());
        assert!(hit.key().is_none());
        visits += 1;
    });
    assert_eq!(visits, 1);
    view.visit(&[YIN, HANG], &mut |hit| {
        assert_eq!(hit.key(), Some(&word));
        assert!(!hit.has_children());
        visits += 1;
    });
    assert_eq!(visits, 2);
}
