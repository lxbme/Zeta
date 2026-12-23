use crate::EditorState;
use crate::popup::PopupContent;
use zeta_types::KeyCombo;
use zeta_types::input::{
    CollectionOffer, Keystroke, LogicalKey as Key, PersonalKey, PersonalLanguage, PersonalResult,
};

impl EditorState {
    pub fn can_collect(&self, before: Option<&str>, predicted: bool) -> bool {
        self.can_learn()
            && !self.in_batch
            && !predicted
            && before
                .is_some_and(|s| self.surrounding_text.get(..self.surrounding_cursor) == Some(s))
    }
}

/// Only the visible, verified candidate can be collected. The range and
/// reading editor live exclusively in the popup, never in the application.
pub struct Collection {
    token: String,
    word: PersonalKey,
    heading: Option<String>,
    range: Option<std::ops::Range<usize>>,
    reading: Option<String>,
    message: Option<&'static str>,
}

pub enum CollectionAction {
    Show,
    Confirm(PersonalKey),
    Continue,
}

impl Collection {
    pub fn new(offer: CollectionOffer, content: &PopupContent) -> Option<Self> {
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

    pub fn action(&mut self, key: &Keystroke) -> CollectionAction {
        if KeyCombo::collect_shortcut().matches_logical(key.logical, key.modifiers) {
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
        match key.logical {
            Key::Escape => {
                self.range = None;
                self.reading = None;
            }
            Key::Enter | Key::KeypadEnter => {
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
                if key.logical == Key::Backspace {
                    value.pop();
                } else if let Some(c) = key.logical.as_ascii_char() {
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
            Key::Left if self.word.lang == PersonalLanguage::Chinese => {
                range.start = range.start.saturating_sub(1);
            }
            Key::Right if self.word.lang == PersonalLanguage::Chinese => {
                range.start = (range.start + 1).min(range.end - 1);
            }
            Key::Up if self.word.lang == PersonalLanguage::Chinese => {
                range.end = (range.end - 1).max(range.start + 1);
            }
            Key::Down if self.word.lang == PersonalLanguage::Chinese => {
                range.end = (range.end + 1).min(self.word.reading.len());
            }
            _ if matches!(key.logical.as_ascii_char(), Some('r' | 'R')) => {
                self.reading = Some(String::new());
            }
            _ => return CollectionAction::Continue,
        }
        CollectionAction::Show
    }

    pub fn label(&self, hints: bool) -> Option<String> {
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
            None if hints => format!("{} 收录", KeyCombo::COLLECT_SHORTCUT),
            None => return self.heading.clone(),
        };
        Some(match &self.heading {
            Some(heading) => format!("{heading}  ·  {hint}"),
            None => hint,
        })
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn finish(&mut self, result: Option<PersonalResult>) -> bool {
        self.message = Some(match result {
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
            self.range = None;
            self.reading = None;
            return true;
        }
        false
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collection_requires_the_exact_visible_prefix_and_choice() {
        let mut content = PopupContent::Candidates {
            composition: Some("林钰  mo".into()),
            candidates: vec![zeta_types::Candidate {
                text: "墨".into(),
                raw_input: "mo".into(),
                lang: zeta_types::CandidateLang::Chinese,
                source: zeta_types::CandidateSource::Rime,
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
}
