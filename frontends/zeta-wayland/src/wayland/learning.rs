use super::*;
pub(super) use zeta_frontend::learning::{Outcome, Receipt};
const KEY_GRACE: Duration = Duration::from_millis(60);

impl WaylandImeState {
    // The daemon retires the token on the next key. When typing outruns
    // the editor’s queued text snapshots, finish reading the IM queue first. The
    // keyboard queue stays ordered and the grace period starts at submission.
    pub(super) fn settle_pending_edit(&mut self) {
        let Some(receipt) = &self.learning_receipt else {
            return;
        };
        self.wait_for_im(receipt.submitted_at() + KEY_GRACE, |s| {
            s.learning_receipt.is_some()
        });
    }

    pub(super) fn wait_for_im(&mut self, deadline: Instant, pending: impl Fn(&Self) -> bool) {
        if self.im_queue.is_none() {
            return;
        }
        while pending(self) && self.dispatch_im(false) {
            if !pending(self) || self.conn.flush().is_err() {
                break;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let Some(guard) = self.conn.prepare_read() else {
                break;
            };
            let mut fd = libc::pollfd {
                fd: guard.connection_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: guard keeps the connection open for the entire poll.
            let ready = unsafe { libc::poll(&mut fd, 1, remaining.as_millis() as i32 + 1) };
            if ready <= 0 || fd.revents & libc::POLLIN == 0 || guard.read().is_err() {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use zeta_protocol::{DaemonRequest, DaemonResponse};
    use zwp_input_method_v2::Event::*;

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

        let (client, mut server) = UnixStream::pair().unwrap();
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
            let receipt = Receipt::prepare(
                case.into(),
                &ime.pending,
                Some("叫linyumo"),
                7,
                Some(7),
                "林钰墨",
            )
            .unwrap();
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
        // Electron can first report the typed pinyin *after* the commit.
        // Subsequent batches describe Backspaces and finally the insertion.
        ime.im = Some(im.clone());
        let vk = registry.bind::<ZwpVirtualKeyboardManagerV1, _, _>(3, 1, &qh, ());
        ime.vk = Some(vk.create_virtual_keyboard(&seat, &qh, ()));
        event(&mut ime, Deactivate);
        event(&mut ime, Done);
        event(&mut ime, Activate);
        event(&mut ime, Done);
        ime.session.virtual_backspace = true;
        ime.session.context.before = Some("linyumo".into());
        ime.apply_delete_and_commit(7, "林钰墨", Some("electron".into()));
        assert!(ime.learning_receipt.is_some());
        ime.serial_before_commit = Some(ime.serial);
        event(&mut ime, normal());
        for prefix in ["叫linyumo", "叫linyu", "叫li", "叫", "叫林钰墨"] {
            event(&mut ime, echo(prefix));
            event(&mut ime, Done);
            assert_eq!(ime.learning_receipt.is_some(), prefix != "叫林钰墨");
        }
        ime.session.context.before = Some("叫linyumo".into());
        ime.apply_delete_and_commit(7, "林钰墨", Some("lost-focus".into()));
        ime.serial_before_commit = Some(ime.serial);
        event(&mut ime, echo("叫linyumo"));
        event(&mut ime, Done);
        assert!(ime.learning_receipt.is_some());
        event(&mut ime, Deactivate);
        event(&mut ime, Done);
        assert!(ime.learning_receipt.is_none());

        // The final Done may already be on the wire when the next physical
        // key arrives. Dispatch it before that key retires the daemon token.
        use wayland_client::Proxy;
        event(&mut ime, Activate);
        event(&mut ime, normal());
        event(&mut ime, echo("公式"));
        event(&mut ime, Done);
        ime.learning_receipt =
            Receipt::chromium("queued".into(), &ime.pending, Some("公式"), 2, "公司");
        ime.serial_before_commit = Some(ime.serial);
        event(&mut ime, echo("公司"));
        ime.im_queue = Some(queue);
        let done = ZwpInputMethodV2::interface()
            .events
            .iter()
            .position(|e| e.name == "done")
            .unwrap() as u32;
        server
            .write_all(&im.id().protocol_id().to_ne_bytes())
            .unwrap();
        server.write_all(&((8 << 16) | done).to_ne_bytes()).unwrap();
        ime.settle_pending_edit();
        assert!(ime.learning_receipt.is_none());
        drop(ime);
        assert_eq!(daemon.join().unwrap(), ["ok", "electron", "queued"]);
    }
}
