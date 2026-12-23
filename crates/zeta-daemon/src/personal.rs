//! A single durable dictionary shared by all input sessions. The private Rime
//! profile is disposable. It never receives ordinary typing or usage counts.
use std::collections::BTreeSet;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};

use anyhow::{Result, ensure};
use zeta_core::{MemoryStore, PinyinEngine};
use zeta_personal::{
    ApplyState, CollectSkip, EventId, Lang, LearningEvent, LearningSpan, LearningView, LexemeKey,
    PersonalService, ServiceOptions, StoreConfig, open_store,
};
use zeta_protocol::{
    PersonalCommand, PersonalEntry, PersonalKey, PersonalLanguage, PersonalReply, PersonalResult,
    PersonalStatus,
};

use crate::DaemonState;

pub(crate) struct Personal {
    pub service: Arc<PersonalService>,
    backend: Arc<dyn PinyinEngine>,
    skipped: Mutex<BTreeSet<LexemeKey>>,
    next: AtomicU64,
}

pub(crate) fn open(config: StoreConfig, legacy: &MemoryStore) -> Result<PersonalService> {
    let service = PersonalService::with_options(
        open_store(&config)?,
        ServiceOptions {
            mining_capacity: 0,
            ..Default::default()
        },
    )?;
    let imported = legacy.migrate_manual_words(&service)?;
    if imported > 0 {
        tracing::info!(imported, "migrated confirmed Tab words");
    }
    Ok(service)
}

impl Personal {
    pub fn new(service: PersonalService, backend: Arc<dyn PinyinEngine>) -> Self {
        let this = Self {
            service: Arc::new(service),
            backend,
            skipped: Mutex::default(),
            next: AtomicU64::new(1),
        };
        this.replay();
        this
    }

    pub(crate) fn replay(&self) {
        self.skipped.lock().unwrap().clear();
        if !self.backend.supports_word_learning() {
            return;
        }
        let snapshot = self.service.snapshot();
        let mut entries: Vec<_> = snapshot.entries().collect();
        entries.sort_by_key(|e| e.last_day);
        for entry in entries {
            if entry.explicit > 0 || entry.flags.retained {
                self.add(&entry.key);
            }
        }
    }

    fn add(&self, key: &LexemeKey) {
        if key.lang() != Lang::Chinese || !self.backend.supports_word_learning() {
            return;
        }
        // A valid spelling can be unavailable in this deployment's character
        // tables. Retain the word for exact lookup even if Rime cannot compose it.
        if !(2..=8).contains(&key.reading().len())
            || self.backend.learn_word(key.reading(), key.text()).is_err()
        {
            self.skipped.lock().unwrap().insert(key.clone());
        }
    }

    // All mutations are serialized by the daemon session lock. Withdraw the
    // projection before admitting a deletion so a failed rebuild leaves the
    // durable word intact. Restore it if the writer rejects this admission.
    fn change(
        &self,
        remove: Option<&LexemeKey>,
        add: Option<&LexemeKey>,
        apply: impl FnOnce() -> ApplyState,
    ) -> Result<ApplyState> {
        let before = self.service.snapshot();
        let removing = remove.filter(|k| before.entry(k).is_some() && Some(*k) != add);
        if let Some(key) = removing
            && key.lang() == Lang::Chinese
            && self.backend.supports_word_learning()
            && !self.skipped.lock().unwrap().remove(key)
        {
            self.backend.forget_word(key.reading(), key.text())?;
        }
        let admission = apply();
        let after = self.service.snapshot();
        if let Some(key) = removing
            && after.entry(key).is_some()
        {
            self.add(key);
        }
        if let Some(key) = add
            && before.entry(key).is_none()
            && after.entry(key).is_some()
        {
            self.add(key);
        }
        Ok(admission)
    }

    pub fn confirmed(
        &self,
        view: Arc<LearningView>,
        previous: Option<&(EventId, LexemeKey)>,
        key: Option<LexemeKey>,
    ) -> Result<Option<(EventId, LexemeKey)>> {
        let id = EventId(self.next.fetch_add(1, Ordering::Relaxed));
        let old = previous.map(|(_, key)| key).filter(|key| {
            self.service
                .snapshot()
                .entry(key)
                .is_some_and(|e| e.explicit == 1 && e.ordinary == 0 && !e.flags.retained)
        });
        let admission = self.change(old, key.as_ref(), || {
            if let Some(key) = &key {
                let event =
                    LearningEvent::new(id, view, vec![LearningSpan::Selected(vec![key.clone()])]);
                match previous {
                    Some((old, _)) => self.service.replace(*old, &event),
                    None => self.service.observe(&event),
                }
            } else {
                previous.map_or(ApplyState::Ignored, |(old, _)| self.service.undo(*old))
            }
        })?;
        ensure!(admission.accepted(), "stale or rejected manual choice");
        Ok(key.map(|key| (id, key)))
    }

    fn status(&self, tab_enabled: bool) -> PersonalStatus {
        let status = self.service.status();
        PersonalStatus {
            visible: status.visible.seq.to_string(),
            saved: status.saved.seq.to_string(),
            pending_writes: status.pending_writes,
            pending_mining: status.pending_mining,
            paused: status.paused,
            read_only: status.read_only,
            save_error: status.save_error.is_some(),
            rime_active: self.backend.supports_word_learning(),
            rime_skipped: self.skipped.lock().unwrap().len(),
            tab_enabled,
        }
    }

    fn collect(
        &self,
        view: &LearningView,
        original: Option<&LexemeKey>,
        key: LexemeKey,
    ) -> Result<ApplyState, PersonalResult> {
        let before = self.service.snapshot();
        match self.service.collect_checked(view, original, key.clone()) {
            Ok(admission) => {
                if admission.accepted() && before.entry(&key).is_none() {
                    self.add(&key);
                }
                Ok(admission)
            }
            Err(CollectSkip::Stale) => Err(PersonalResult::Stale),
            Err(CollectSkip::AlreadyRetained(observed)) => {
                let status = self.service.status();
                Err(if status.saved.seq >= observed.seq {
                    PersonalResult::AlreadyRetained
                } else if status.save_error.is_some() {
                    PersonalResult::Unsaved
                } else {
                    PersonalResult::Pending
                })
            }
        }
    }

    fn clear(&self) -> Result<ApplyState> {
        if self.backend.supports_word_learning() {
            self.backend.clear_learned_words()?;
        }
        self.skipped.lock().unwrap().clear();
        let admission = self.service.clear();
        if !admission.accepted() {
            self.replay();
        }
        Ok(admission)
    }
}

fn personal_key(key: &LexemeKey) -> PersonalKey {
    PersonalKey {
        lang: match key.lang() {
            Lang::Chinese => PersonalLanguage::Chinese,
            Lang::English => PersonalLanguage::English,
        },
        reading: key.reading().iter().map(|s| s.to_string()).collect(),
        text: key.text().into(),
    }
}

fn checked_key(key: &PersonalKey) -> Option<LexemeKey> {
    let lang = match key.lang {
        PersonalLanguage::Chinese => Lang::Chinese,
        PersonalLanguage::English => Lang::English,
    };
    if key.reading.len() > 512
        || key.reading.iter().any(|s| s.len() > 12)
        || (lang == Lang::Chinese
            && (key.text.chars().count() != key.reading.len()
                || !key.text.chars().all(zeta_core::context::is_han)))
        || (lang == Lang::English && key.text.len() > 512)
    {
        return None;
    }
    let reading = key.reading.iter().map(String::as_str).collect::<Vec<_>>();
    LexemeKey::new(lang, &reading, &key.text).ok()
}

fn personal_page(
    snapshot: &zeta_personal::Snapshot,
    limit: usize,
    cursor: Option<String>,
    reply: &mut PersonalReply,
) -> Result<(), PersonalResult> {
    use zeta_personal::{Cursor, Row, RowKey};
    if !(1..=200).contains(&limit) {
        return Err(PersonalResult::Invalid);
    }
    let source = snapshot.meta().receipt();
    let cursor = if let Some(token) = cursor {
        let (store, generation, seq, ordinal, last): ([u8; 16], u64, u64, u64, PersonalKey) =
            serde_json::from_str(&token).map_err(|_| PersonalResult::Stale)?;
        if store != source.store_id
            || generation != source.generation
            || seq != source.seq
            || ordinal == u64::MAX
        {
            return Err(PersonalResult::Stale);
        }
        let key = checked_key(&last).ok_or(PersonalResult::Stale)?;
        Cursor::After {
            source,
            ordinal,
            key: RowKey::Word(key),
        }
    } else {
        Cursor::Start
    };
    // Words sort before all links and barriers. Look ahead one word so the
    // final page never advertises an empty continuation into those records.
    let page = snapshot
        .export(&cursor, limit + 1)
        .map_err(|_| PersonalResult::Stale)?;
    for row in page.rows {
        let Row::Word(entry) = row else { break };
        if reply.entries.len() == limit {
            let last = &reply.entries.last().unwrap().key;
            reply.next = Some(
                serde_json::to_string(&(
                    source.store_id,
                    source.generation,
                    source.seq,
                    page.ordinal.checked_add(1).ok_or(PersonalResult::Stale)?,
                    last,
                ))
                .map_err(|_| PersonalResult::Invalid)?,
            );
            break;
        }
        reply.entries.push(PersonalEntry {
            key: personal_key(&entry.key),
            explicit: entry.explicit,
            ordinary: entry.ordinary,
            retained: entry.flags.retained,
            legacy: entry.flags.legacy,
            mined: entry.flags.mined,
        });
    }
    Ok(())
}

pub(crate) struct Offer {
    token: String,
    revision: u64,
    original: LexemeKey,
    view: Arc<LearningView>,
}

impl Offer {
    pub fn issue(entry: &mut crate::SessionEntry) -> Option<zeta_protocol::CollectionOffer> {
        let original = entry.engine.collection_key()?;
        let view = entry.personal_view.clone()?;
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).ok()?;
        let token = format!("{:032x}", u128::from_le_bytes(nonce));
        let key = personal_key(&original);
        entry.collection = Some(Self {
            token: token.clone(),
            revision: entry.engine.revision(),
            original,
            view,
        });
        Some(zeta_protocol::CollectionOffer { token, key })
    }
}

pub(crate) async fn collect_candidate(
    state: &DaemonState,
    session_id: &str,
    token: &str,
    key: PersonalKey,
) -> PersonalReply {
    use PersonalResult::{Invalid, Pending, Rejected, Saved, Stale, Unavailable, Unsaved};
    let mut reply = PersonalReply {
        result: Unavailable,
        entries: vec![],
        next: None,
        status: None,
    };
    let Some(personal) = &state.personal else {
        return reply;
    };
    let enabled = state
        .runtime
        .read()
        .await
        .config
        .general
        .rime_manual_learning;
    let mut sessions = state.sessions.lock().await;
    reply.result = Stale;
    let Some(entry) = sessions.get_mut(session_id) else {
        return reply;
    };
    let Some(offer) = entry.collection.as_ref().filter(|o| {
        o.token == token
            && o.revision == entry.engine.revision()
            && entry.engine.collection_key().as_ref() == Some(&o.original)
    }) else {
        return reply;
    };
    let Some(word) = checked_key(&key)
        .filter(|w| w.lang() == offer.original.lang() && offer.original.text().contains(w.text()))
    else {
        reply.result = Invalid;
        return reply;
    };
    reply.result = match personal.collect(&offer.view, Some(&offer.original), word) {
        Err(result) => result,
        Ok(admission) => match personal.service.poll(admission) {
            ApplyState::Saved(_) => Saved,
            ApplyState::Visible(_) => Pending,
            ApplyState::Unsaved(..) => Unsaved,
            ApplyState::Ignored => Stale,
            _ => Rejected,
        },
    };
    entry.collection = None;
    reply.status = Some(personal.status(enabled));
    reply
}

pub(crate) async fn request(state: &DaemonState, command: PersonalCommand) -> PersonalReply {
    let mut reply = PersonalReply {
        result: PersonalResult::Unavailable,
        entries: vec![],
        next: None,
        status: None,
    };
    let Some(personal) = &state.personal else {
        return reply;
    };
    reply.result = action(state, personal, command, &mut reply).await;
    let enabled = state
        .runtime
        .read()
        .await
        .config
        .general
        .rime_manual_learning;
    reply.status = Some(personal.status(enabled));
    reply
}

async fn action(
    state: &DaemonState,
    personal: &Personal,
    command: PersonalCommand,
    reply: &mut PersonalReply,
) -> PersonalResult {
    use PersonalResult::{Invalid, Rejected, Saved, Stale, Unsaved};
    let service = &personal.service;
    match command {
        PersonalCommand::List { limit, cursor } => {
            return personal_page(&service.snapshot(), limit, cursor, reply)
                .err()
                .unwrap_or(PersonalResult::Ok);
        }
        PersonalCommand::Status { retry_save } => {
            if retry_save {
                let service = service.clone();
                if !matches!(
                    tokio::task::spawn_blocking(move || service.flush()).await,
                    Ok(Ok(()))
                ) {
                    return Unsaved;
                }
            }
            return PersonalResult::Ok;
        }
        _ => {}
    }

    let admission = {
        let mut sessions = state.sessions.lock().await;
        match command {
            PersonalCommand::Pause { paused } => {
                service.set_paused(paused);
                if service.status().paused != paused {
                    return Rejected;
                }
                for entry in sessions.values_mut() {
                    entry.manual = Default::default();
                }
                return PersonalResult::Ok;
            }
            PersonalCommand::Collect { key } => {
                let Some(word) = checked_key(&key) else {
                    return Invalid;
                };
                match personal.collect(&service.view(), None, word) {
                    Ok(admission) => admission,
                    Err(result) => return result,
                }
            }
            PersonalCommand::Forget { key } => {
                let Some(word) = checked_key(&key) else {
                    return Invalid;
                };
                let Ok(admission) =
                    personal.change(Some(&word), None, || service.forget(word.clone()))
                else {
                    return Rejected;
                };
                if admission.accepted() {
                    for entry in sessions.values_mut() {
                        entry.manual.forget(&word);
                    }
                }
                admission
            }
            PersonalCommand::Clear => {
                let Ok(admission) = personal.clear() else {
                    return Rejected;
                };
                if admission.accepted() {
                    for entry in sessions.values_mut() {
                        entry.manual = Default::default();
                    }
                }
                admission
            }
            _ => unreachable!(),
        }
    };
    match service.poll(admission) {
        ApplyState::Rejected(_) | ApplyState::Transient => Rejected,
        ApplyState::Ignored => Stale,
        ApplyState::Saved(_) => Saved,
        _ => {
            // Durability waits never hold the input lock.
            let service = service.clone();
            match tokio::task::spawn_blocking(move || service.save(admission)).await {
                Ok(Ok(_)) => Saved,
                _ => Unsaved,
            }
        }
    }
}
