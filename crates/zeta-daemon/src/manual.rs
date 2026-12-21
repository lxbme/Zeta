//! Only an editor echo can turn a completed picker operation into a preference.
//! At most one outstanding token per session. The next non-modifier key,
//! reset, context change or explicit memory deletion retires it.
use std::time::{Duration, Instant};

use crate::personal::Personal;
use anyhow::Result;
use std::sync::Arc;
use zeta_core::{EngineAction, ManualEdit};
use zeta_personal::{EventId, Lang, LearningView, LexemeKey};

const RECEIPT_TTL: Duration = Duration::from_secs(3);

struct Pending {
    token: String,
    at: Instant,
    edit: ManualEdit,
    view: Arc<LearningView>,
}

#[derive(Default)]
pub(crate) struct ManualReceipts {
    pending: Option<Pending>,
    // Session-local engine edit id and its reversible contribution. Other sessions
    // may independently confirm the same word without changing its Rime weight.
    last: Option<(u64, (EventId, LexemeKey))>,
}

impl ManualReceipts {
    pub fn cancel_pending(&mut self) {
        self.pending = None;
    }

    pub fn forget(&mut self, key: &LexemeKey) {
        if self.last.as_ref().is_some_and(|(_, (_, old))| old == key) {
            self.last = None;
            self.cancel_pending();
        }
        // The pending view carries the original deletion barrier. The
        // service rejects a late confirmation for a forgotten target.
    }

    pub fn stage(
        &mut self,
        edit: ManualEdit,
        action: &EngineAction,
        before: Option<&str>,
        view: Arc<LearningView>,
    ) -> Option<String> {
        let EngineAction::Commit {
            delete_before_chars,
            text,
            ..
        } = action
        else {
            return None;
        };
        if !before?.ends_with(&edit.expected_suffix)
            || *delete_before_chars != edit.expected_suffix.chars().count()
            || *text == edit.expected_suffix
        {
            return None;
        }
        if let Some(word) = &edit.word {
            if !(2..=8).contains(&word.syllables.len()) || !text.starts_with(&word.text) {
                return None;
            }
        } else if self
            .last
            .as_ref()
            .is_none_or(|(id, _)| Some(*id) != edit.replaces)
        {
            return None;
        }

        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).ok()?;
        let token = format!("{:032x}", u128::from_le_bytes(nonce));
        self.pending = Some(Pending {
            token: token.clone(),
            at: Instant::now(),
            edit,
            view,
        });
        Some(token)
    }

    pub fn confirm(&mut self, token: &str, personal: &Personal) -> Result<()> {
        let Some(pending) = self.pending.take_if(|p| p.token == token) else {
            return Ok(());
        };
        if pending.at.elapsed() > RECEIPT_TTL {
            return Ok(());
        }
        let edit = pending.edit;
        let previous = self
            .last
            .as_ref()
            .filter(|(id, _)| Some(*id) == edit.replaces)
            .map(|(_, event)| event);
        let word = edit
            .word
            .map(|w| LexemeKey::new(Lang::Chinese, &w.syllables, &w.text))
            .transpose()?;
        self.last = personal
            .confirmed(pending.view, previous, word)?
            .map(|event| (edit.id, event));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::sync::Mutex;
    use zeta_core::{ManualWord, PinyinCandidate, PinyinEngine};
    use zeta_personal::{PersonalService, VolatileStore};

    #[derive(Default)]
    struct Backend(Mutex<BTreeSet<String>>);

    impl PinyinEngine for Backend {
        fn supports_word_learning(&self) -> bool {
            true
        }
        fn name(&self) -> &'static str {
            "private"
        }
        fn query(&self, _: &str, _: usize) -> Vec<PinyinCandidate> {
            unreachable!()
        }
        fn learn_word(&self, syllables: &[&str], text: &str) -> Result<bool> {
            assert_eq!(syllables, ["lin", "yu", "mo"]);
            anyhow::ensure!(
                text != "林钰我",
                "not available in the Rime character table"
            );
            Ok(self.0.lock().unwrap().insert(text.to_owned()))
        }
        fn forget_word(&self, _: &[&str], text: &str) -> Result<bool> {
            Ok(self.0.lock().unwrap().remove(text))
        }
        fn clear_learned_words(&self) -> Result<()> {
            self.0.lock().unwrap().clear();
            Ok(())
        }
    }

    fn choose(
        personal: &Personal,
        session: &mut ManualReceipts,
        before: Option<&str>,
    ) -> Option<String> {
        let word = ManualWord {
            syllables: vec!["lin", "yu", "mo"],
            text: "林钰墨".into(),
        };
        let action = EngineAction::Commit {
            text: word.text.clone(),
            delete_before_chars: 7,
            mode_badge: String::new(),
            is_undo_flip: false,
            hint: None,
            candidates: vec![],
            selected_index: 0,
            semantic_trigger: None,
        };
        session.stage(
            ManualEdit {
                id: 1,
                replaces: None,
                expected_suffix: "linyumo".into(),
                word: Some(word),
            },
            &action,
            before,
            personal.service.view(),
        )
    }

    #[test]
    fn only_a_matching_live_token_can_teach_once() {
        let backend = Arc::new(Backend::default());
        let service = PersonalService::new(Box::new(VolatileStore::new().unwrap())).unwrap();
        let db = Personal::new(service, backend.clone());
        let mut session = ManualReceipts::default();
        assert!(choose(&db, &mut session, None).is_none());
        assert!(choose(&db, &mut session, Some("linyuma")).is_none());
        let stale = choose(&db, &mut session, Some("叫linyumo")).unwrap();
        session.cancel_pending();
        session.confirm(&stale, &db).unwrap();
        let expired = choose(&db, &mut session, Some("linyumo")).unwrap();
        session.pending.as_mut().unwrap().at -= RECEIPT_TTL;
        session.confirm(&expired, &db).unwrap();
        let token = choose(&db, &mut session, Some("linyumo")).unwrap();
        session.confirm(&stale, &db).unwrap();
        assert!(db.service.snapshot().entries().next().is_none());
        assert!(backend.0.lock().unwrap().is_empty());
        for _ in 0..2 {
            session.confirm(&token, &db).unwrap();
        }
        assert_eq!(db.service.snapshot().entries().next().unwrap().explicit, 1);
        let action = EngineAction::Commit {
            text: "linyumo".into(),
            delete_before_chars: 3,
            is_undo_flip: true,
            mode_badge: String::new(),
            candidates: vec![],
            hint: None,
            selected_index: 0,
            semantic_trigger: None,
        };
        let undo = ManualEdit {
            id: 2,
            replaces: Some(1),
            expected_suffix: "林钰墨".into(),
            word: None,
        };
        let t = session
            .stage(undo, &action, Some("我叫林钰墨"), db.service.view())
            .unwrap();
        assert_eq!(backend.0.lock().unwrap().len(), 1);
        session.confirm(&t, &db).unwrap();
        assert!(backend.0.lock().unwrap().is_empty());
        assert!(db.service.snapshot().entries().next().is_none());
    }

    #[test]
    fn sessions_share_one_projection_and_undo_only_their_own_contribution() {
        let backend = Arc::new(Backend::default());
        let service = PersonalService::new(Box::new(VolatileStore::new().unwrap())).unwrap();
        let db = Personal::new(service, backend.clone());
        let word = LexemeKey::new(Lang::Chinese, &["lin", "yu", "mo"], "林钰墨").unwrap();
        let first = db
            .confirmed(db.service.view(), None, Some(word.clone()))
            .unwrap();
        let second = db
            .confirmed(db.service.view(), None, Some(word.clone()))
            .unwrap();
        assert_eq!(db.service.snapshot().count(&word), 2);
        db.confirmed(db.service.view(), first.as_ref(), None)
            .unwrap();
        assert_eq!(db.service.snapshot().count(&word), 1);
        assert_eq!(backend.0.lock().unwrap().len(), 1);
        db.confirmed(db.service.view(), second.as_ref(), None)
            .unwrap();
        assert!(backend.0.lock().unwrap().is_empty());
    }
    #[test]
    fn unprojectable_replacement_stays_in_the_dictionary_and_can_be_undone() {
        let backend = Arc::new(Backend::default());
        let service = PersonalService::new(Box::new(VolatileStore::new().unwrap())).unwrap();
        let db = Personal::new(service, backend.clone());
        let word = |text| LexemeKey::new(Lang::Chinese, &["lin", "yu", "mo"], text).unwrap();
        let old = word("林钰墨");
        let new = word("林钰我");
        let first = db
            .confirmed(db.service.view(), None, Some(old.clone()))
            .unwrap();
        let second = db
            .confirmed(db.service.view(), first.as_ref(), Some(new.clone()))
            .unwrap();
        assert!(backend.0.lock().unwrap().is_empty());
        assert!(db.service.snapshot().entry(&old).is_none());
        assert_eq!(db.service.snapshot().count(&new), 1);
        db.confirmed(db.service.view(), second.as_ref(), None)
            .unwrap();
        assert!(db.service.snapshot().entry(&new).is_none());
    }

    #[test]
    fn delayed_editor_confirmation_cannot_restore_a_forgotten_word() {
        let backend = Arc::new(Backend::default());
        let service = PersonalService::new(Box::new(VolatileStore::new().unwrap())).unwrap();
        let db = Personal::new(service, backend.clone());
        let mut session = ManualReceipts::default();
        let token = choose(&db, &mut session, Some("linyumo")).unwrap();
        let key = LexemeKey::new(Lang::Chinese, &["lin", "yu", "mo"], "林钰墨").unwrap();
        assert!(db.service.forget(key.clone()).accepted());
        assert!(session.confirm(&token, &db).is_err());
        assert!(db.service.snapshot().entry(&key).is_none());
        assert!(backend.0.lock().unwrap().is_empty());
    }
}
