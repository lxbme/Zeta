//! A learning token is valid for one exact editor transaction only. Neither
//! the locally predicted prefix nor a successful submission is evidence.
use super::{Duration, EditorState, Instant};

const ECHO_TIMEOUT: Duration = Duration::from_millis(500);
const MAX_STALLED_ECHOES: usize = 4;

pub struct Receipt {
    token: String,
    pub expires: Instant,
    expected: Expected,
}

enum Expected {
    Atomic {
        text: String,
        cursor: usize,
        deletion: Option<usize>,
    },
    // Chromium may queue an echo for each virtual Backspace. The original
    // range must be seen in the editor before we accept the inserted word.
    Chromium {
        remaining: String,
        inserted: String,
        context: Option<(String, String)>,
        stalled_echoes: usize,
    },
}

pub enum Outcome {
    Confirm(String),
    Advance(Receipt),
    Reject,
}

impl Receipt {
    pub fn is_chromium(&self) -> bool {
        matches!(self.expected, Expected::Chromium { .. })
    }
    pub fn submitted_at(&self) -> Instant {
        self.expires - ECHO_TIMEOUT
    }

    pub fn prepare(
        token: String,
        field: &EditorState,
        before: Option<&str>,
        delete_chars: usize,
        delete_bytes: Option<u32>,
        inserted: &str,
    ) -> Option<Self> {
        let before = before?;
        if !field.can_learn()
            || field.in_batch
            || field.surrounding_text.get(..field.surrounding_cursor) != Some(before)
        {
            return None;
        }
        // Virtual Backspace is handled separately from an atomic delete.
        let start = if delete_chars == 0 {
            before.len()
        } else {
            before.len().checked_sub(delete_bytes? as usize)?
        };
        if before.get(start..)? == inserted {
            return None;
        }
        let mut text = field.surrounding_text.clone();
        text.replace_range(start..before.len(), inserted);
        Some(Self {
            token,
            expires: Instant::now() + ECHO_TIMEOUT,
            expected: Expected::Atomic {
                text,
                cursor: start + inserted.len(),
                deletion: (delete_chars > 0 && !inserted.is_empty()).then_some(start),
            },
        })
    }

    pub fn chromium(
        token: String,
        field: &EditorState,
        before: Option<&str>,
        delete_chars: usize,
        inserted: &str,
    ) -> Option<Self> {
        if !field.active
            || field.in_batch
            || field.learning_suspended
            || field.is_password
            || field.is_address
            || (field.has_content_type && !field.ordinary_text)
            || (field.has_surrounding && field.surrounding_cursor != field.surrounding_anchor)
        {
            return None;
        }
        let before = before?;
        let (start, _) = before
            .char_indices()
            .rev()
            .nth(delete_chars.checked_sub(1)?)?;
        let removed = &before[start..];
        if removed == inserted || inserted.is_empty() {
            return None;
        }
        // On a first edit the client may publish neither text nor content
        // type until after the IME submits the word. Wait for both below.
        let context = (field.can_learn()
            && field.surrounding_text.get(..field.surrounding_cursor) == Some(before))
        .then(|| {
            (
                before[..start].to_owned(),
                field.surrounding_text[before.len()..].to_owned(),
            )
        });
        Some(Self {
            token,
            expires: Instant::now() + ECHO_TIMEOUT,
            expected: Expected::Chromium {
                remaining: removed.to_owned(),
                inserted: inserted.to_owned(),
                context,
                stalled_echoes: 0,
            },
        })
    }

    pub fn observe(mut self, field: &EditorState) -> Outcome {
        if Instant::now() >= self.expires || !field.can_learn() || !field.fresh_surrounding {
            return Outcome::Reject;
        }
        match &mut self.expected {
            Expected::Atomic {
                text,
                cursor,
                deletion,
            } => {
                if field.surrounding_cursor != *cursor || field.surrounding_text != *text {
                    // Writer may report the exact deletion and insertion separately.
                    // Accept a single intermediate snapshot with both sides intact.
                    // Only the full post-edit snapshot can confirm the transaction.
                    if let Some(start) = deletion.take()
                        && field.surrounding_cursor == start
                        && field.surrounding_text.get(..start) == text.get(..start)
                        && field.surrounding_text.get(start..) == text.get(*cursor..)
                    {
                        return Outcome::Advance(self);
                    }
                    return Outcome::Reject;
                }
            }
            Expected::Chromium {
                remaining,
                inserted,
                context,
                stalled_echoes,
            } => {
                let Some((left, right)) = field
                    .surrounding_text
                    .split_at_checked(field.surrounding_cursor)
                else {
                    return Outcome::Reject;
                };
                let (prefix, suffix) = match context.as_ref() {
                    Some(pair) => pair,
                    None => {
                        let Some(prefix) = left.strip_suffix(remaining.as_str()) else {
                            return Outcome::Reject;
                        };
                        context.insert((prefix.to_owned(), right.to_owned()))
                    }
                };
                let Some(current) = left.strip_prefix(prefix) else {
                    return Outcome::Reject;
                };
                if current == inserted && right == suffix {
                    return Outcome::Confirm(self.token);
                }
                // Chromium adds a placeholder break in an empty contenteditable
                // or collapses a paragraph separator to that break. Allow only
                // this intermediate snapshot. Keep the original suffix for
                // the exact final match above.
                let empty_line = left.is_empty()
                    && right.len().abs_diff(suffix.len()) == 1
                    && right.bytes().all(|b| b == b'\n')
                    && suffix.bytes().all(|b| b == b'\n');
                if (right != suffix && !empty_line) || !remaining.starts_with(current) {
                    return Outcome::Reject;
                }
                // A state-only commit can echo the last deletion again. Bound
                // consecutive stalls, not the entire transaction. Each reset
                // strictly shortens the source and never extends the deadline.
                if current.len() < remaining.len() {
                    remaining.truncate(current.len());
                    *stalled_echoes = 0;
                } else if *stalled_echoes < MAX_STALLED_ECHOES {
                    *stalled_echoes += 1;
                } else {
                    return Outcome::Reject;
                }
                return Outcome::Advance(self);
            }
        }
        Outcome::Confirm(self.token)
    }

    #[cfg(test)]
    fn confirm(self, field: &EditorState) -> Option<String> {
        match self.observe(field) {
            Outcome::Confirm(token) => Some(token),
            _ => None,
        }
    }
}

impl EditorState {
    pub fn can_learn(&self) -> bool {
        self.active
            && self.ordinary_text
            && !self.learning_suspended
            && !self.is_password
            && !self.is_address
            && self.has_surrounding
            && self.surrounding_anchor == self.surrounding_cursor
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn field(prefix: &str) -> EditorState {
        EditorState {
            active: true,
            ordinary_text: true,
            has_surrounding: true,
            surrounding_text: format!("{prefix}。"),
            surrounding_anchor: prefix.len(),
            surrounding_cursor: prefix.len(),
            ..Default::default()
        }
    }

    fn stream(source: &EditorState) -> Option<Receipt> {
        Receipt::prepare(
            "token".into(),
            source,
            Some("叫linyumo"),
            7,
            Some(7),
            "林钰墨",
        )
    }

    #[test]
    fn writer_reports_deletion_before_the_inserted_word_in_one_transaction() {
        let source = field("叫linyumo");
        let snapshot = |prefix| EditorState {
            fresh_surrounding: true,
            ..field(prefix)
        };
        let pending = || {
            let receipt = stream(&source).unwrap();
            let deadline = receipt.expires;
            let Outcome::Advance(pending) = receipt.observe(&snapshot("叫")) else {
                panic!("the exact deleted range is intermediate, never confirmation");
            };
            assert_eq!(pending.expires, deadline);
            pending
        };
        assert_eq!(
            pending().confirm(&snapshot("叫林钰墨")).as_deref(),
            Some("token")
        );
        assert!(matches!(
            pending().observe(&snapshot("叫")),
            Outcome::Reject
        ));
        assert!(matches!(
            pending().observe(&snapshot("叫淋浴魔")),
            Outcome::Reject
        ));
        assert!(matches!(
            pending().observe(&EditorState {
                surrounding_text: "叫林钰墨！".into(),
                ..snapshot("叫林钰墨")
            }),
            Outcome::Reject
        ));
        assert!(matches!(
            pending().observe(&EditorState {
                learning_suspended: true,
                ..snapshot("叫林钰墨")
            }),
            Outcome::Reject
        ));
        assert!(matches!(
            stream(&source).unwrap().observe(&snapshot("叫lin")),
            Outcome::Reject
        ));
    }

    #[test]
    fn stream_requires_exact_atomic_range_and_an_eligible_field() {
        let source = field("叫linyumo");
        assert!(stream(&source).is_some());
        assert!(stream(&field("叫linyume")).is_none());
        assert!(
            Receipt::prepare("t".into(), &source, Some("叫linyumo"), 7, None, "林钰墨").is_none()
        );
        for bad in [
            EditorState {
                active: false,
                ..source.clone()
            },
            EditorState {
                ordinary_text: false,
                ..source.clone()
            },
            EditorState {
                is_password: true,
                ..source.clone()
            },
            EditorState {
                is_address: true,
                ..source.clone()
            },
            EditorState {
                has_surrounding: false,
                ..source.clone()
            },
            EditorState {
                in_batch: true,
                ..source.clone()
            },
            EditorState {
                surrounding_anchor: 0,
                ..source.clone()
            },
        ] {
            assert!(stream(&bad).is_none());
        }
    }

    #[test]
    fn preedit_and_undo_require_the_exact_utf8_result_on_both_sides() {
        let start = field("叫");
        let insert =
            || Receipt::prepare("insert".into(), &start, Some("叫"), 0, None, "林钰墨").unwrap();
        let mut end = field("叫林钰墨");
        assert!(insert().confirm(&end).is_none());
        end.fresh_surrounding = true;
        assert_eq!(insert().confirm(&end).as_deref(), Some("insert"));
        let mut expired = insert();
        expired.expires = Instant::now();
        assert!(expired.confirm(&end).is_none());
        let mut undo = field("叫linyumo");
        undo.fresh_surrounding = true;
        let replace =
            Receipt::prepare("undo".into(), &end, Some("叫林钰墨"), 3, Some(9), "linyumo");
        assert_eq!(replace.unwrap().confirm(&undo).as_deref(), Some("undo"));
        for bad in [
            EditorState {
                surrounding_cursor: 3,
                surrounding_anchor: 3,
                ..end.clone()
            },
            EditorState {
                surrounding_anchor: 0,
                ..end.clone()
            },
            EditorState {
                surrounding_text: "叫林钰墨！".into(),
                ..end.clone()
            },
            EditorState {
                surrounding_text: "看林钰墨。".into(),
                ..end.clone()
            },
            EditorState {
                is_password: true,
                ..end.clone()
            },
        ] {
            assert!(insert().confirm(&bad).is_none());
        }
    }

    #[test]
    fn chromium_requires_an_observed_source_and_an_exact_final_edit() {
        let echo = |prefix| EditorState {
            fresh_surrounding: true,
            ..field(prefix)
        };
        let start = EditorState {
            active: true,
            ..Default::default()
        };
        let prepare =
            || Receipt::chromium("t".into(), &start, Some("linyumo"), 7, "林钰墨").unwrap();
        // A prediction alone, even one followed by the right final word, is insufficient.
        assert!(matches!(
            prepare().observe(&echo("叫林钰墨")),
            Outcome::Reject
        ));
        let partial = || {
            let Outcome::Advance(first) = prepare().observe(&echo("叫linyumo")) else {
                panic!()
            };
            let Outcome::Advance(next) = first.observe(&echo("叫li")) else {
                panic!()
            };
            next
        };
        for bad in [
            echo("叫lin"),
            echo("叫林钰墨林钰墨"),
            echo("看林钰墨"),
            echo("叫淋浴魔"),
            EditorState {
                surrounding_text: "叫林钰墨！".into(),
                ..echo("叫林钰墨")
            },
            EditorState {
                surrounding_anchor: 0,
                ..echo("叫林钰墨")
            },
            EditorState {
                ordinary_text: false,
                ..echo("叫林钰墨")
            },
            EditorState {
                is_password: true,
                ..echo("叫林钰墨")
            },
            EditorState {
                is_address: true,
                ..echo("叫林钰墨")
            },
            EditorState {
                learning_suspended: true,
                ..echo("叫林钰墨")
            },
            field("叫林钰墨"),
        ] {
            assert!(matches!(partial().observe(&bad), Outcome::Reject));
        }
        let mut expired = partial();
        expired.expires = Instant::now();
        assert!(matches!(
            expired.observe(&echo("叫林钰墨")),
            Outcome::Reject
        ));
        assert_eq!(partial().confirm(&echo("叫林钰墨")).as_deref(), Some("t"));
    }

    #[test]
    fn chromium_duplicate_snapshots_between_backspaces_do_not_exhaust_the_receipt() {
        // Electron 44 on Hyprland can echo each intermediate deletion twice.
        // The final word arrives beyond the eleventh update for seven keys.
        for prefix in ["", "你好"] {
            let start = EditorState {
                active: true,
                ordinary_text: true,
                has_content_type: true,
                ..Default::default()
            };
            let mut receipt = Receipt::chromium(
                "word".into(),
                &start,
                Some(&format!("{prefix}linyumo")),
                7,
                "林钰墨",
            )
            .unwrap();
            let deadline = receipt.expires;
            let snapshot = |part: &str| {
                let left = format!("{prefix}{part}");
                EditorState {
                    fresh_surrounding: true,
                    surrounding_text: if left.is_empty() {
                        "\n".into()
                    } else {
                        left.clone()
                    },
                    ..field(&left)
                }
            };
            for step in [
                "linyumo", "linyum", "linyu", "linyu", "liny", "liny", "lin", "lin", "li", "li",
                "l", "l", "", "", "",
            ] {
                let Outcome::Advance(next) = receipt.observe(&snapshot(step)) else {
                    panic!("stopped before the final word at {step:?}");
                };
                assert_eq!(next.expires, deadline);
                receipt = next;
            }
            assert_eq!(
                receipt.confirm(&snapshot("林钰墨")).as_deref(),
                Some("word")
            );
        }
    }

    #[test]
    fn chromium_empty_paragraph_can_temporarily_change_its_line_breaks() {
        let snapshot = |left: &str, right: &str| EditorState {
            surrounding_text: format!("{left}{right}"),
            fresh_surrounding: true,
            ..field(left)
        };
        let start = |before, suffix| {
            Receipt::chromium(
                "word".into(),
                &snapshot(before, suffix),
                Some(before),
                7,
                "林钰墨",
            )
            .unwrap()
        };
        // A Tiptap paragraph followed by a button exposes two newlines
        // with text, and a single placeholder newline when empty.
        let blank = snapshot("", "\n");
        let after_delete = || {
            let Outcome::Advance(next) = start("linyumo", "\n\n").observe(&blank) else {
                panic!("lost the receipt while the paragraph was empty");
            };
            next
        };
        assert_eq!(
            after_delete()
                .confirm(&snapshot("林钰墨", "\n\n"))
                .as_deref(),
            Some("word")
        );
        for bad in [
            snapshot("林钰墨", "\n"),
            snapshot("林钰墨", ""),
            snapshot("林钰墨", "。"),
            snapshot("林钰墨", "\n\n\n"),
            snapshot("林玉墨", "\n\n"),
        ] {
            assert!(matches!(after_delete().observe(&bad), Outcome::Reject));
        }
        for (left, right, echo) in [
            ("linyumo", "内容", snapshot("", "\n")),
            ("linyumo", "\n\n", snapshot("", "内容")),
            ("linyumo", "\n\n", snapshot("l", "\n")),
            ("叫linyumo", "\n\n", snapshot("叫", "\n")),
        ] {
            assert!(matches!(start(left, right).observe(&echo), Outcome::Reject));
        }
    }

    #[test]
    fn chromium_undo_counts_characters_and_bounds_repeated_echoes() {
        let prepare = || {
            Receipt::chromium(
                "undo".into(),
                &field("叫林钰墨"),
                Some("叫林钰墨"),
                3,
                "linyumo",
            )
            .unwrap()
        };
        let echo = |prefix| EditorState {
            fresh_surrounding: true,
            ..field(prefix)
        };
        let Outcome::Advance(partial) = prepare().observe(&echo("叫林钰")) else {
            panic!()
        };
        assert_eq!(partial.confirm(&echo("叫linyumo")).as_deref(), Some("undo"));
        let mut receipt = prepare();
        for _ in 0..10 {
            match receipt.observe(&echo("叫林钰")) {
                Outcome::Advance(next) => receipt = next,
                Outcome::Reject => return,
                Outcome::Confirm(_) => panic!("partial deletion was credited"),
            }
        }
        panic!("repeated snapshots kept the receipt alive");
    }
}
