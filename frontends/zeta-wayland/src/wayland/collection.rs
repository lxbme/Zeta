use super::*;
pub(super) use zeta_frontend::collection::{Collection, CollectionAction};
use zeta_types::input::CollectionOffer;
impl WaylandImeState {
    fn can_collect(&self) -> bool {
        self.session.field.editable()
            && self.pending.can_collect(
                self.session.context.before.as_deref(),
                self.session.context.is_predicted(),
            )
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
            content.set_heading(menu.label(
                zeta_capsule::style_for(&self.popup.theme.snapshot, content).show_shortcut_hints,
            ));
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
        let key = self.keystroke(code);
        if !key.logical.is_input() {
            return false;
        }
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
            let token = self.collection.as_ref().unwrap().token().to_owned();
            let result = self.client.collect(token, key);
            if !self.dispatch_im(true) || !self.can_collect() {
                self.cancel_collection();
                return true;
            }
            let Some(menu) = &mut self.collection else {
                return true;
            };
            finished = menu.finish(result);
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
    fn stale_selected_and_unclassified_surrounding_text_cannot_collect() {
        let (client, _server) = std::os::unix::net::UnixStream::pair().unwrap();
        let conn = Connection::from_socket(client).unwrap();
        let mut ime = WaylandImeState::new(conn, "test".into(), PathBuf::new(), None);
        ime.session.field.active = true;
        ime.pending.active = true;
        ime.session.context.before = Some("林".into());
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
        ime.session.context.replace(Some("林".into()), 0, "");
        assert!(!ime.can_collect());
        ime.session.context.observe(Some("林".into()), true);
        ime.session.context.before = Some("临".into());
        assert!(!ime.can_collect());
        ime.session.context.before = Some("林".into());
        ime.pending.learning_suspended = true;
        assert!(!ime.can_collect());
    }
}
