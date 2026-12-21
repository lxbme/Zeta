//! A learning token is valid for one exact editor transaction only. Neither
//! the locally predicted prefix nor a successful Wayland flush is evidence.
use super::*;

const ECHO_TIMEOUT: Duration = Duration::from_millis(500);

pub(super) struct Receipt {
    token: String,
    pub(super) expires: Instant,
    text: String,
    cursor: usize,
}

impl Receipt {
    pub(super) fn prepare(
        token: String,
        field: &PendingImState,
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
        // Virtual Backspace is not an atomic edit. Never credit its result.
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
            text,
            cursor: start + inserted.len(),
        })
    }

    pub(super) fn confirm(self, field: &PendingImState) -> Option<String> {
        (Instant::now() < self.expires
            && field.can_learn()
            && field.fresh_surrounding
            && field.surrounding_cursor == self.cursor
            && field.surrounding_text == self.text)
            .then_some(self.token)
    }
}

impl PendingImState {
    pub(super) fn can_learn(&self) -> bool {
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
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use zwp_input_method_v2::Event::*;

    fn field(prefix: &str) -> PendingImState {
        PendingImState {
            active: true,
            ordinary_text: true,
            has_surrounding: true,
            surrounding_text: format!("{prefix}。"),
            surrounding_anchor: prefix.len(),
            surrounding_cursor: prefix.len(),
            ..Default::default()
        }
    }

    fn stream(source: &PendingImState) -> Option<Receipt> {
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
    fn stream_requires_exact_atomic_range_and_an_eligible_field() {
        let source = field("叫linyumo");
        assert!(stream(&source).is_some());
        assert!(stream(&field("叫linyume")).is_none());
        assert!(
            Receipt::prepare("t".into(), &source, Some("叫linyumo"), 7, None, "林钰墨").is_none()
        );
        for bad in [
            PendingImState {
                active: false,
                ..source.clone()
            },
            PendingImState {
                ordinary_text: false,
                ..source.clone()
            },
            PendingImState {
                is_password: true,
                ..source.clone()
            },
            PendingImState {
                is_address: true,
                ..source.clone()
            },
            PendingImState {
                has_surrounding: false,
                ..source.clone()
            },
            PendingImState {
                in_batch: true,
                ..source.clone()
            },
            PendingImState {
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
            PendingImState {
                surrounding_cursor: 3,
                surrounding_anchor: 3,
                ..end.clone()
            },
            PendingImState {
                surrounding_anchor: 0,
                ..end.clone()
            },
            PendingImState {
                surrounding_text: "叫林钰墨！".into(),
                ..end.clone()
            },
            PendingImState {
                surrounding_text: "看林钰墨。".into(),
                ..end.clone()
            },
            PendingImState {
                is_password: true,
                ..end.clone()
            },
        ] {
            assert!(insert().confirm(&bad).is_none());
        }
    }

    #[test]
    fn only_one_same_focus_post_fence_echo_reaches_the_daemon() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("test.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let daemon = std::thread::spawn(move || {
            let mut stream = BufReader::new(listener.accept().unwrap().0);
            let mut confirmations = vec![];
            let mut line = String::new();
            while stream.read_line(&mut line).unwrap() != 0 {
                if let DaemonRequest::ConfirmLearning { session_id, token } =
                    serde_json::from_str(&line).unwrap()
                {
                    assert_eq!(session_id, "test");
                    confirmations.push(token);
                }
                writeln!(
                    stream.get_mut(),
                    "{}",
                    serde_json::to_string(&DaemonResponse::OK).unwrap()
                )
                .unwrap();
                line.clear();
            }
            confirmations
        });

        let (client, _server) = UnixStream::pair().unwrap();
        let conn = Connection::from_socket(client).unwrap();
        let queue = conn.new_event_queue::<WaylandImeState>();
        let qh = queue.handle();
        let registry = conn.display().get_registry(&qh, ());
        let seat = registry.bind::<WlSeat, _, _>(1, 7, &qh, ());
        let manager = registry.bind::<ZwpInputMethodManagerV2, _, _>(2, 1, &qh, ());
        let im = manager.get_input_method(&seat, &qh, ());
        let mut ime = WaylandImeState::new(conn.clone(), "test".into(), path, None);
        let event = |ime: &mut WaylandImeState, event| {
            WaylandImeState::event(ime, &im, event, &(), &conn, &qh);
        };
        let normal = || ContentType {
            purpose: WEnum::Value(ContentPurpose::Normal),
            hint: WEnum::Value(ContentHint::empty()),
        };
        let echo = |prefix: &str| SurroundingText {
            text: format!("{prefix}。"),
            cursor: prefix.len() as u32,
            anchor: prefix.len() as u32,
        };
        event(&mut ime, Activate);
        for case in [
            "ok",
            "early",
            "no_echo",
            "external",
            "duplicate",
            "focus",
            "private",
            "wrong",
        ] {
            event(&mut ime, normal());
            event(&mut ime, echo("叫linyumo"));
            event(&mut ime, Done);
            let mut receipt = stream(&ime.pending).unwrap();
            receipt.token = case.into();
            ime.learning_receipt = Some(receipt);
            ime.serial_before_commit = Some(ime.serial);
            match case {
                "early" => ime.serial_before_commit = None,
                "no_echo" => event(&mut ime, Done),
                "external" => event(
                    &mut ime,
                    TextChangeCause {
                        cause: WEnum::Value(ChangeCause::Other),
                    },
                ),
                "duplicate" => event(&mut ime, echo("叫林钰墨")),
                "focus" => {
                    event(&mut ime, Deactivate);
                    event(&mut ime, Activate);
                    event(&mut ime, normal());
                }
                "private" => event(
                    &mut ime,
                    ContentType {
                        purpose: WEnum::Value(ContentPurpose::Normal),
                        hint: WEnum::Value(ContentHint::SensitiveData),
                    },
                ),
                "wrong" => {
                    event(&mut ime, echo("叫淋浴魔"));
                    event(&mut ime, Done);
                }
                _ => {}
            }
            for _ in 0..2 {
                event(&mut ime, echo("叫林钰墨"));
                event(&mut ime, Done);
            }
            assert!(ime.learning_receipt.is_none());
            if matches!(case, "focus" | "private") {
                assert!(ime.pending.learning_suspended);
                event(&mut ime, Deactivate);
                event(&mut ime, Done);
                assert!(!ime.pending.learning_suspended);
                event(&mut ime, Activate);
            }
        }
        drop(ime);
        assert_eq!(daemon.join().unwrap(), ["ok"]);
    }
}
