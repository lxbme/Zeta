use zeta_personal::{LexemeKey, PersonalHit, PersonalView, SYLLABLES, SyllableId};

pub fn score(view: &dyn PersonalView, word: &LexemeKey) -> Option<f32> {
    let ids = word
        .reading()
        .iter()
        .map(|s| SyllableId(SYLLABLES.binary_search(s).unwrap() as u16))
        .collect::<Vec<_>>();
    let mut result = None;
    view.visit(&ids, &mut |hit| {
        if let PersonalHit::Word { key, evidence, .. } = hit
            && *key == word
        {
            assert!(result.replace(*evidence).is_none(), "duplicate hit");
        }
    });
    result
}
