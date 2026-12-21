use super::*;
use zeta_core::{KeyEvent, ZetaEngine};
use zeta_protocol::{CollectionOffer, PersonalKey, PersonalLanguage, PersonalResult};

/// Only the visible, verified candidate can be collected. The range and
/// reading editor live exclusively in the popup, never in the application.
pub(super) struct Collection {
    token: String,
    word: PersonalKey,
    heading: Option<String>,
    range: Option<std::ops::Range<usize>>,
    reading: Option<String>,
    message: Option<&'static str>,
}

enum CollectionAction {
    Show,
    Confirm(PersonalKey),
    Continue,
}

impl Collection {
    fn new(offer: CollectionOffer, content: &PopupContent) -> Option<Self> {
        let PopupContent::Candidates {
            composition,
            candidates,
            selected_index,
            ..
        } = content
        else {
            return None;
        };
        let word = offer.key;
        // The picker shows previously fixed characters in the heading and
        // only the remaining choice in the grid. Verify both visible parts.
        let selected = candidates.get(*selected_index)?;
        let prefix = composition
            .as_deref()
            .and_then(|s| s.split_once("  "))
            .map_or("", |(text, _)| text);
        if offer.token.is_empty()
            || selected.text.is_empty()
            || word.text.strip_prefix(prefix) != Some(&selected.text)
            || word.reading.is_empty()
            || (word.lang == PersonalLanguage::Chinese
                && word.text.chars().count() != word.reading.len())
        {
            return None;
        }
        Some(Self {
            token: offer.token,
            word,
            heading: composition.clone(),
            range: None,
            reading: None,
            message: None,
        })
    }

    fn selected(&self, range: &std::ops::Range<usize>) -> PersonalKey {
        let mut key = self.word.clone();
        if key.lang == PersonalLanguage::Chinese {
            key.text = key
                .text
                .chars()
                .skip(range.start)
                .take(range.len())
                .collect();
            key.reading = key.reading[range.clone()].to_vec();
        }
        if let Some(value) = &self.reading {
            key.reading = value.split_whitespace().map(String::from).collect();
        }
        key
    }

    fn action(&mut self, key: &KeyEvent) -> CollectionAction {
        if ZetaEngine::collect_shortcut().matches(key) {
            self.range = Some(0..self.word.reading.len());
            self.reading = None;
            self.message = None;
            return CollectionAction::Show;
        }
        let Some(range) = &mut self.range else {
            return CollectionAction::Continue;
        };
        if key.modifiers.has_non_shift() {
            return CollectionAction::Continue;
        }
        self.message = None;
        match key.keyval {
            keysym::ESCAPE => {
                self.range = None;
                self.reading = None;
            }
            keysym::RETURN | keysym::KP_ENTER => {
                let range = range.clone();
                let word = self.selected(&range);
                if word.reading.is_empty()
                    || (word.lang == PersonalLanguage::Chinese && word.reading.len() != range.len())
                {
                    self.message = Some("每字一个音节，用空格分隔");
                } else {
                    return CollectionAction::Confirm(word);
                }
            }
            _ if self.reading.is_some() => {
                let value = self.reading.as_mut().unwrap();
                if key.keyval == keysym::BACKSPACE {
                    value.pop();
                } else if let Some(c) = key.as_ascii_char() {
                    if value.len() < self.word.reading.len() * 8 {
                        if c.is_ascii_alphabetic() {
                            value.push(c.to_ascii_lowercase());
                        } else if c == ' ' || c == '\'' {
                            value.push(' ');
                        }
                    }
                } else {
                    return CollectionAction::Continue;
                }
            }
            keysym::LEFT if self.word.lang == PersonalLanguage::Chinese => {
                range.start = range.start.saturating_sub(1);
            }
            keysym::RIGHT if self.word.lang == PersonalLanguage::Chinese => {
                range.start = (range.start + 1).min(range.end - 1);
            }
            keysym::UP if self.word.lang == PersonalLanguage::Chinese => {
                range.end = (range.end - 1).max(range.start + 1);
            }
            keysym::DOWN if self.word.lang == PersonalLanguage::Chinese => {
                range.end = (range.end + 1).min(self.word.reading.len());
            }
            _ if matches!(key.as_ascii_char(), Some('r' | 'R')) => {
                self.reading = Some(String::new());
            }
            _ => return CollectionAction::Continue,
        }
        CollectionAction::Show
    }

    fn label(&self, hints: bool) -> Option<String> {
        if let Some(range) = &self.range {
            let word = self.selected(range);
            let reading = match &self.reading {
                Some(value) => format!("{value}│"),
                None => word.reading.join(" "),
            };
            let help = if self.reading.is_some() {
                "空格分音节"
            } else if self.word.lang == PersonalLanguage::Chinese && self.word.reading.len() > 1 {
                "←→ 起点 · ↑↓ 终点 · R 改读音"
            } else {
                "R 改读音"
            };
            let hint = self.message.unwrap_or(help);
            return Some(format!(
                "收录 {}  {}  ·  {hint} · ↵ 确认 · Esc 取消",
                word.text, reading
            ));
        }
        let hint = match self.message {
            Some(message) => message.to_owned(),
            None if hints => format!("{} 收录", ZetaEngine::COLLECT_SHORTCUT),
            None => return self.heading.clone(),
        };
        Some(match &self.heading {
            Some(heading) => format!("{heading}  ·  {hint}"),
            None => hint,
        })
    }
}

impl WaylandImeState {
    fn can_collect(&self) -> bool {
        self.active
            && !self.is_password
            && !self.is_address
            && self.pending.can_learn()
            && !self.pending.in_batch
            && self.predicted_at.is_none()
            && self.surrounding_before.as_deref().is_some_and(|before| {
                self.pending
                    .surrounding_text
                    .get(..self.pending.surrounding_cursor)
                    == Some(before)
            })
    }

    pub(super) fn cancel_collection(&mut self) {
        if self.collection.take().is_some() {
            self.hide_popup();
        }
    }

    pub(super) fn show_candidates(
        &mut self,
        offer: Option<CollectionOffer>,
        mut content: PopupContent,
        qh: &QueueHandle<Self>,
    ) {
        self.collection = offer
            .filter(|_| self.can_collect())
            .and_then(|offer| Collection::new(offer, &content));
        self.draw_candidates(&mut content, qh);
    }

    fn draw_candidates(&mut self, content: &mut PopupContent, qh: &QueueHandle<Self>) {
        if let Some(menu) = &self.collection {
            content.set_heading(menu.label(self.popup.theme.show_shortcut_hints));
        }
        // A rendering failure can leave an older menu visible.
        if !self.draw_popup(content, qh) {
            self.cancel_collection();
        }
    }

    pub(super) fn collection_press(&mut self, code: u32, qh: &QueueHandle<Self>) -> bool {
        if self.collection.is_none() {
            return false;
        }
        let sym = self.keyval_for_evdev(code);
        if keysym::is_modifier(sym) {
            return false;
        }
        let key = KeyEvent::special(sym, self.current_modifiers());
        let action = self.collection.as_mut().unwrap().action(&key);
        if matches!(action, CollectionAction::Continue) {
            return false;
        }
        // A key captured by the menu stays local even when the target changes
        // while synchronizing Wayland or waiting for the daemon.
        self.active_repeat = None;
        let ready = self.dispatch_im(true) && self.can_collect();
        self.grabbed_keys.insert(code);
        if !ready || self.collection.is_none() {
            self.cancel_collection();
            return true;
        }

        let mut finished = false;
        if let CollectionAction::Confirm(key) = action {
            let token = self.collection.as_ref().unwrap().token.clone();
            let response = self.client.request(&DaemonRequest::CollectCandidate {
                session_id: self.session_id.clone(),
                token,
                key,
            });
            if !self.dispatch_im(true) || !self.can_collect() {
                self.cancel_collection();
                return true;
            }
            let Some(menu) = &mut self.collection else {
                return true;
            };
            let result = match response {
                Some(DaemonResponse::Personal(reply)) => Some(reply.result),
                _ => None,
            };
            menu.message = Some(match result {
                Some(PersonalResult::Saved) => "已收录并保存",
                Some(PersonalResult::Pending) => "已收录，等待保存",
                Some(PersonalResult::AlreadyRetained) => "已收录过此词",
                Some(PersonalResult::Unsaved) => "已生效，保存失败，请在词库中重试",
                Some(PersonalResult::Invalid) => "读音无效，请用退格修改",
                Some(PersonalResult::Stale) => "候选已失效，请重新选择",
                Some(_) => "无法收录，请检查词库状态",
                None => "收录结果未知，请检查个人词库",
            });
            if result != Some(PersonalResult::Invalid) {
                menu.range = None;
                menu.reading = None;
                finished = true;
            }
        }
        if let Some(mut content @ PopupContent::Candidates { .. }) = self.popup.last_content.clone()
        {
            self.draw_candidates(&mut content, qh);
        }
        if finished {
            self.collection = None;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collection_requires_the_exact_visible_prefix_and_choice() {
        let mut content = PopupContent::Candidates {
            composition: Some("林钰  mo".into()),
            candidates: vec![zeta_core::Candidate {
                text: "墨".into(),
                raw_input: "mo".into(),
                lang: zeta_core::CandidateLang::Chinese,
                source: zeta_core::CandidateSource::Rime,
                score: 1.,
                comment: None,
            }],
            selected_index: 0,
            page_label: None,
            show_page_keys: false,
            grid: true,
        };
        let mut offer = CollectionOffer {
            token: "valid".into(),
            key: PersonalKey {
                lang: PersonalLanguage::Chinese,
                text: "林钰墨".into(),
                reading: vec!["lin".into(), "yu".into(), "mo".into()],
            },
        };
        assert!(Collection::new(offer.clone(), &content).is_some());
        content.set_heading(Some("淋浴  mo".into()));
        assert!(Collection::new(offer.clone(), &content).is_none());
        content.set_heading(Some("林钰  mo".into()));
        offer.key.text = "林钰默".into();
        assert!(Collection::new(offer.clone(), &content).is_none());
        offer.key.text = "林钰墨".into();
        offer.key.reading.pop();
        assert!(Collection::new(offer, &content).is_none());
    }

    #[test]
    fn stale_selected_and_unclassified_surrounding_text_cannot_collect() {
        let (client, _server) = std::os::unix::net::UnixStream::pair().unwrap();
        let conn = Connection::from_socket(client).unwrap();
        let mut ime = WaylandImeState::new(conn, "test".into(), PathBuf::new(), None);
        ime.active = true;
        ime.pending.active = true;
        ime.surrounding_before = Some("林".into());
        ime.pending.has_surrounding = true;
        ime.pending.surrounding_text = "林".into();
        ime.pending.surrounding_cursor = 3;
        ime.pending.surrounding_anchor = 3;
        assert!(!ime.can_collect());
        ime.pending.ordinary_text = true;
        assert!(ime.can_collect());
        ime.pending.surrounding_anchor = 0;
        assert!(!ime.can_collect());
        ime.pending.surrounding_anchor = 3;
        ime.predicted_at = Some(Instant::now());
        assert!(!ime.can_collect());
        ime.predicted_at = None;
        ime.surrounding_before = Some("临".into());
        assert!(!ime.can_collect());
        ime.surrounding_before = Some("林".into());
        ime.pending.learning_suspended = true;
        assert!(!ime.can_collect());
    }
}
