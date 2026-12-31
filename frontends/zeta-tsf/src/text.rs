//! All document access is scoped to a TSF edit cookie. Windows ranges count
//! UTF-16 code units, while Zeta uses Unicode scalar counts for replacements.
use crate::{registration::Lifetime, service::Host};
use std::{
    cell::{Cell, RefCell},
    mem::ManuallyDrop,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use windows::{
    Win32::{
        Foundation::*,
        System::Com::CoTaskMemFree,
        UI::{
            Controls::EM_GETPASSWORDCHAR, Input::KeyboardAndMouse::GetFocus, TextServices::*,
            WindowsAndMessaging::*,
        },
    },
    core::*,
};
use zeta_client::input::InputClient;
use zeta_frontend::{
    Edit, EditorState, Effect, Panel, Session,
    collection::{Collection, CollectionAction},
    learning::{Outcome, Receipt},
    popup::PopupContent,
    voice::Action,
};
use zeta_theme::Snapshot;
use zeta_types::input::Keystroke;

type Callback = Box<dyn FnOnce(u32) -> Result<()>>;
#[implement(ITfEditSession, Agile = false)]
struct Transaction {
    callback: RefCell<Option<Callback>>,
    _lifetime: Lifetime,
}
impl ITfEditSession_Impl for Transaction_Impl {
    fn DoEditSession(&self, ec: u32) -> Result<()> {
        let callback = self.callback.take().ok_or(E_UNEXPECTED)?;
        callback(ec)
    }
}

pub fn request(
    ctx: &ITfContext,
    id: u32,
    timing: TF_CONTEXT_EDIT_CONTEXT_FLAGS,
    callback: impl FnOnce(u32) -> Result<()> + 'static,
) -> Result<()> {
    let session: ITfEditSession = Transaction {
        callback: RefCell::new(Some(Box::new(callback))),
        _lifetime: Lifetime::default(),
    }
    .into();
    unsafe { ctx.RequestEditSession(id, &session, timing)?.ok() }
}

#[implement(ITfCompositionSink, Agile = false)]
struct Sink {
    ended: Rc<Cell<bool>>,
    _lifetime: Lifetime,
}
impl ITfCompositionSink_Impl for Sink_Impl {
    fn OnCompositionTerminated(&self, _: u32, _: Ref<ITfComposition>) -> Result<()> {
        self.ended.set(true);
        Ok(())
    }
}

fn selection(ctx: &ITfContext, ec: u32) -> Result<ITfRange> {
    let mut value = [TF_SELECTION::default()];
    let mut fetched = 0;
    unsafe {
        ctx.GetSelection(ec, TF_DEFAULT_SELECTION, &mut value, &mut fetched)?;
        ManuallyDrop::take(&mut value[0].range).ok_or_else(|| E_FAIL.into())
    }
}

fn set_caret(ctx: &ITfContext, ec: u32, range: &ITfRange) -> Result<()> {
    unsafe {
        let caret = range.Clone()?;
        caret.Collapse(ec, TF_ANCHOR_END)?;
        let mut selection = [TF_SELECTION {
            range: ManuallyDrop::new(Some(caret)),
            style: TF_SELECTIONSTYLE {
                ase: TF_AE_NONE,
                fInterimChar: false.into(),
            },
        }];
        let result = ctx.SetSelection(ec, &selection);
        ManuallyDrop::drop(&mut selection[0].range);
        result
    }
}

fn window_class(hwnd: HWND) -> String {
    let mut name = [0; 64];
    let len = unsafe { GetClassNameW(hwnd, &mut name) };
    String::from_utf16_lossy(&name[..len as usize])
}

// Windows 11 Notepad returns E_FAIL for GUID_PROP_INPUTSCOPE even in an
// ordinary document. Never generalize this exception to unknown fields.
fn allow_missing_scope(error: HRESULT, class: &str, root: &str, style: i32, masked: bool) -> bool {
    error == E_FAIL
        && class == "RichEditD2DPT"
        && root == "Notepad"
        && style & (ES_MULTILINE | ES_PASSWORD | ES_READONLY) == ES_MULTILINE
        && !masked
}

fn bypass(ctx: &ITfContext, ec: u32, range: &ITfRange) -> Result<bool> {
    unsafe {
        let focus = GetFocus();
        let class = window_class(focus);
        if class.to_ascii_lowercase().contains("edit")
            && GetWindowLongW(focus, GWL_STYLE) & ES_PASSWORD != 0
        {
            return Ok(true);
        }
        let prop = ctx.GetAppProperty(&GUID_PROP_INPUTSCOPE)?;
        let value = match prop.GetValue(ec, range) {
            Ok(value) => value,
            Err(error)
                if class == "RichEditD2DPT"
                    && GetFocus() == focus
                    && allow_missing_scope(
                        error.code(),
                        &class,
                        &window_class(GetAncestor(focus, GA_ROOT)),
                        GetWindowLongW(focus, GWL_STYLE),
                        SendMessageW(focus, EM_GETPASSWORDCHAR, None, None).0 != 0,
                    ) =>
            {
                return Ok(false);
            }
            Err(error) => return Err(error),
        };
        let Ok(unknown) = IUnknown::try_from(&value) else {
            return Ok(false);
        };
        let scope: ITfInputScope = unknown.cast()?;
        let mut scopes = std::ptr::null_mut();
        let mut count = 0;
        scope.GetInputScopes(&mut scopes, &mut count)?;
        let private = !scopes.is_null()
            && std::slice::from_raw_parts(scopes, count as usize)
                .iter()
                .any(|s| {
                    matches!(
                        *s,
                        IS_PASSWORD
                            | IS_NUMERIC_PASSWORD
                            | IS_NUMERIC_PIN
                            | IS_ALPHANUMERIC_PIN
                            | IS_PRIVATE
                            | IS_URL
                    )
                });
        CoTaskMemFree(Some(scopes.cast()));
        Ok(private)
    }
}

fn text(range: &ITfRange, ec: u32) -> Result<String> {
    let mut buf = [0; 512];
    let mut count = 0;
    unsafe {
        range.GetText(ec, 0, &mut buf, &mut count)?;
    }
    decode_prefix(&buf[..count as usize])
}

pub fn decode_prefix(units: &[u16]) -> Result<String> {
    // A bounded lookbehind can start in the middle of a surrogate pair.
    let start = usize::from(matches!(units.first(), Some(0xdc00..=0xdfff)));
    String::from_utf16(&units[start..]).map_err(|_| E_FAIL.into())
}

pub fn suffix(before: &str, count: usize) -> Result<&str> {
    if count == 0 {
        return Ok("");
    }
    let (offset, _) = before.char_indices().rev().nth(count - 1).ok_or(E_FAIL)?;
    Ok(&before[offset..])
}

fn snapshot(
    at: &ITfRange,
    ec: u32,
    classic: Option<crate::classic::Classic>,
) -> Result<EditorState> {
    let prefix = if let Some(edit) = classic {
        edit.prefix()?
    } else {
        unsafe {
            let range = at.Clone()?;
            range.Collapse(ec, TF_ANCHOR_START)?;
            let mut shifted = 0;
            range.ShiftStart(ec, -512, &mut shifted, std::ptr::null())?;
            text(&range, ec)?
        }
    };
    Ok(EditorState {
        active: true,
        has_surrounding: true,
        ordinary_text: true,
        fresh_surrounding: true,
        surrounding_cursor: prefix.len(),
        surrounding_anchor: prefix.len(),
        surrounding_text: prefix,
        ..Default::default()
    })
}

fn deletion(range: &ITfRange, ec: u32, before: &str, count: usize) -> Result<()> {
    if count == 0 {
        return Ok(());
    }
    let expected = suffix(before, count)?;
    let units = expected.encode_utf16().count() as i32;
    let mut shifted = 0;
    unsafe {
        // A popup can repair the word immediately before the composition.
        // Verify just that prefix, then include the preedit in the same edit.
        let prefix = range.Clone()?;
        prefix.Collapse(ec, TF_ANCHOR_START)?;
        prefix.ShiftStart(ec, -units, &mut shifted, std::ptr::null())?;
        if shifted != -units || text(&prefix, ec)? != expected {
            return Err(E_FAIL.into());
        }
        range.ShiftStartToRange(ec, &prefix, TF_ANCHOR_START)?;
    }
    Ok(())
}

pub enum Decision {
    Edit(Effect),
    Voice(Action),
    Menu(CollectionAction),
}

pub struct Editor {
    pub context: ITfContext,
    session: Session,
    client: InputClient,
    composition: Option<ITfComposition>,
    ended: Rc<Cell<bool>>,
    theme: Arc<Snapshot>,
    popup: Option<crate::panel::Popup>,
    feed: crate::events::Feed,
    pending: Option<(Keystroke, String, Decision)>,
    collection: Option<(Collection, PopupContent)>,
}

impl Drop for Editor {
    fn drop(&mut self) {
        // Includes failed TSF calls and externally terminated compositions.
        self.client.close();
    }
}

impl Editor {
    fn new(context: &ITfContext, theme: Arc<Snapshot>) -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!(
            "tsf-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let path = zeta_client::load_socket_path(None).map_err(|_| E_FAIL)?;
        let mut client = InputClient::new(path, id);
        // The TSF DLL runs in the editor. The foreground hook can still
        // describe the previous app when the terminal starts accepting keys.
        if let Ok(exe) = std::env::current_exe()
            && let Some(name) = exe.file_name().and_then(|s| s.to_str())
        {
            client.set_app_class(name.to_owned());
        }
        client.try_focus(false).ok_or(E_FAIL)?;
        let feed = crate::events::Feed::new(&mut client);
        Ok(Self {
            feed,
            collection: None,
            popup: None,
            pending: None,
            context: context.clone(),
            client,
            session: Session::default(),
            composition: None,
            ended: Rc::default(),
            theme,
        })
    }

    pub fn close(mut self, id: u32) {
        if let Some(comp) = self.composition.take()
            && !self.ended.get()
        {
            let ended = self.ended.clone();
            let _ = request(
                &self.context,
                id,
                TF_ES_ASYNCDONTCARE | TF_ES_READWRITE,
                move |ec| unsafe {
                    if ended.get() {
                        return Ok(());
                    }
                    let range = comp.GetRange()?;
                    range.SetText(ec, 0, &[])?;
                    comp.EndComposition(ec)
                },
            );
        }
    }

    pub fn process(
        host: &Host,
        ctx: &ITfContext,
        ec: u32,
        key: Keystroke,
        mut previous: Option<Self>,
        consumed: &Cell<bool>,
        probe: bool,
    ) -> Result<Option<Self>> {
        let generation = host.generation.get();
        let caret = selection(ctx, ec)?;
        if bypass(ctx, ec, &caret)? || !unsafe { caret.IsEmpty(ec)? }.as_bool() {
            if let Some(editor) = previous.take() {
                editor.close(host.id.get());
            }
            return Ok(None);
        }
        let mut editor = match previous.take() {
            Some(e) if !e.ended.get() => e,
            _ => Self::new(ctx, host.current_theme())?,
        };
        let range = if let Some(comp) = &editor.composition {
            let range = unsafe { comp.GetRange()? };
            if !unsafe { range.IsEqualEnd(ec, &caret, TF_ANCHOR_END)? }.as_bool() {
                editor.close(host.id.get());
                return Ok(None);
            }
            range
        } else {
            caret
        };
        let transitory = unsafe { ctx.GetStatus()?.dwStaticFlags & TF_SS_TRANSITORY != 0 };
        let classic = transitory.then(crate::classic::Classic::focused).flatten();
        let field = snapshot(&range, ec, classic)?;
        let before = &field.surrounding_text;
        let effect = if let Some((tested, prefix, effect)) = editor.pending.take() {
            if key != tested || before != &prefix {
                editor.close(host.id.get());
                return Ok(None);
            }
            effect
        } else {
            if editor.session.context.before.as_ref().is_some_and(|old| {
                old != before && !(before.encode_utf16().count() >= 511 && old.ends_with(before))
            }) {
                editor.collection = None;
                editor.client.reset();
                editor.session.invalidate();
            }
            editor.theme = host.current_theme();
            editor.session.observe(&field);
            editor.session.context.observe(Some(before.clone()), true);
            if key.logical.is_input()
                && field.can_collect(Some(before), false)
                && let Some((menu, _)) = editor.collection.as_mut()
                && let action = menu.action(&key)
                && !matches!(action, CollectionAction::Continue)
            {
                Decision::Menu(action)
            } else if let Some(voice) = editor.feed.press(key, &editor.session) {
                if key.physical.is_modifier() {
                    return Ok(Some(editor));
                }
                Decision::Voice(voice)
            } else if !key.logical.is_input() || (key.modifiers.ctrl && key.modifiers.alt) {
                return Ok(Some(editor));
            } else {
                let mut connected = false;
                let effect =
                    editor
                        .session
                        .key(key, editor.theme.doc.base.tab_picker_layout, |input| {
                            let reply = editor.client.key(input);
                            connected = reply.is_some();
                            reply
                        });
                if !connected || host.generation.get() != generation {
                    editor.close(host.id.get());
                    return Ok(None);
                }
                Decision::Edit(effect)
            }
        };
        if probe
            && !matches!(
                effect,
                Decision::Edit(Effect {
                    edit: Edit::Forward,
                    ..
                })
            )
        {
            editor.pending = Some((key, before.clone(), effect));
            consumed.set(true);
            return Ok(Some(editor));
        }
        editor.apply(host, ec, range, field, consumed, effect)?;
        Ok(Some(editor))
    }

    pub fn release(&mut self, key: zeta_types::input::PhysicalKey) {
        self.feed.release(key, &self.session, &mut self.client);
    }

    fn apply(
        &mut self,
        host: &Host,
        ec: u32,
        range: ITfRange,
        field: EditorState,
        consumed: &Cell<bool>,
        decision: Decision,
    ) -> Result<()> {
        let generation = host.generation.get();
        let ctx = &self.context.clone();
        let before = &field.surrounding_text;
        let classic = if unsafe { ctx.GetStatus()?.dwStaticFlags & TF_SS_TRANSITORY != 0 } {
            crate::classic::Classic::focused()
        } else {
            None
        };
        let dictation = matches!(decision, Decision::Voice(Action::Insert(_)));
        let mut effect = match decision {
            Decision::Edit(effect) => effect,
            Decision::Voice(action) => self.feed.action(action, &mut self.client),
            Decision::Menu(action) => {
                consumed.set(true);
                let Some((menu, content)) = self.collection.as_mut() else {
                    return Ok(());
                };
                if !field.can_collect(Some(before), false) {
                    return Err(E_FAIL.into());
                }
                let finished = if let CollectionAction::Confirm(word) = action {
                    let result = self.client.collect(menu.token().to_owned(), word);
                    menu.finish(result)
                } else {
                    false
                };
                content.set_heading(
                    menu.label(zeta_capsule::style_for(&self.theme, content).show_shortcut_hints),
                );
                crate::panel::present(
                    &mut self.popup,
                    Panel::Show(content.clone(), None),
                    &self.theme,
                    ctx,
                    ec,
                    &range,
                    None,
                );
                if finished || self.popup.is_none() {
                    self.collection = None;
                }
                return Ok(());
            }
        };
        let before_edit = if matches!(effect.panel, Panel::Show(..))
            && matches!(effect.edit, Edit::Replace { .. } | Edit::Preedit { .. })
        {
            crate::panel::caret(ctx, ec, &range).ok()
        } else {
            None
        };
        match effect.edit {
            Edit::Forward => {}
            Edit::None => consumed.set(true),
            Edit::Preedit { text, .. } => unsafe {
                if self.composition.is_none() && !text.is_empty() {
                    let sink: ITfCompositionSink = Sink {
                        ended: self.ended.clone(),
                        _lifetime: Lifetime::default(),
                    }
                    .into();
                    self.composition = Some(
                        ctx.cast::<ITfContextComposition>()?
                            .StartComposition(ec, &range, &sink)?,
                    );
                }
                range.SetText(ec, 0, &text.encode_utf16().collect::<Vec<_>>())?;
                consumed.set(true);
                set_caret(ctx, ec, &range)?;
                if text.is_empty() {
                    self.finish(ec)?;
                }
                self.session.field.has_preedit = self.composition.is_some();
            },
            Edit::Replace {
                delete_before_chars,
                text: replacement,
                learning_token,
            } => unsafe {
                if classic.is_none() {
                    deletion(&range, ec, before, delete_before_chars)?;
                }
                let receipt = learning_token.and_then(|t| {
                    Receipt::prepare(
                        t,
                        &field,
                        Some(before),
                        delete_before_chars,
                        field.delete_bytes(Some(before), delete_before_chars),
                        &replacement,
                    )
                });
                if let Some(edit) = classic {
                    if self.composition.is_some() {
                        range.SetText(ec, 0, &[])?;
                        self.finish(ec)?;
                    }
                    edit.replace(before, delete_before_chars, &replacement)?;
                } else {
                    range.SetText(ec, 0, &replacement.encode_utf16().collect::<Vec<_>>())?;
                }
                consumed.set(true);
                self.session.context.replace(
                    Some(before.clone()),
                    delete_before_chars,
                    &replacement,
                );
                self.finish(ec)?;
                if classic.is_none() {
                    set_caret(ctx, ec, &range)?;
                }
                if let Some(receipt) = receipt
                    && host.generation.get() == generation
                {
                    let actual = snapshot(&selection(ctx, ec)?, ec, classic)?;
                    if let Outcome::Confirm(token) = receipt.observe(&actual) {
                        self.client.confirm(token);
                    }
                }
            },
        }
        if host.generation.get() != generation {
            return Ok(());
        }
        if dictation && consumed.get() {
            self.client.voice_committed();
        }
        if !matches!(effect.panel, Panel::Keep) {
            self.collection = None;
            if let Panel::Show(content, offer) = &mut effect.panel
                && let Some(offer) = offer.take()
                && field.can_collect(
                    self.session.context.before.as_deref(),
                    self.session.context.is_predicted(),
                )
                && let Some(menu) = Collection::new(offer, content)
            {
                content.set_heading(
                    menu.label(zeta_capsule::style_for(&self.theme, content).show_shortcut_hints),
                );
                self.collection = Some((menu, content.clone()));
            }
        }
        self.feed.expires = match &effect.panel {
            Panel::Show(content, _) => {
                zeta_capsule::hint_timeout(&zeta_capsule::style_for(&self.theme, content), content)
                    .and_then(|d| std::time::Instant::now().checked_add(d))
            }
            Panel::Keep => self.feed.expires,
            Panel::Hide => None,
        };
        crate::panel::present(
            &mut self.popup,
            effect.panel,
            &self.theme,
            ctx,
            ec,
            &range,
            before_edit,
        );
        if self.popup.is_none() {
            self.collection = None;
        }
        Ok(())
    }

    fn finish(&mut self, ec: u32) -> Result<()> {
        if let Some(comp) = self.composition.take() {
            unsafe {
                comp.EndComposition(ec)?;
            }
            self.ended = Rc::default();
        }
        self.session.field.has_preedit = false;
        Ok(())
    }
}

impl Host {
    fn current_theme(&self) -> Arc<Snapshot> {
        let mut live = self.theme.borrow_mut();
        let _ = live.poll(); // A bad revision leaves the last valid snapshot in place.
        live.snapshot.clone()
    }

    pub fn tick(self: &Rc<Self>) {
        let mut slot = self.editor.borrow_mut();
        let Some(editor) = slot.as_mut() else { return };
        if editor.pending.is_some() {
            return;
        }
        let theme = self.current_theme();
        let changed = !Arc::ptr_eq(&theme, &editor.theme);
        editor.theme = theme;
        let effect = match editor.feed.poll(&mut editor.session, &mut editor.client) {
            Ok(None)
                if !editor
                    .popup
                    .as_ref()
                    .is_some_and(|popup| changed || popup.needs_refresh()) =>
            {
                return;
            }
            Ok(effect) => effect,
            Err(_) => {
                drop(slot);
                self.reset();
                return;
            }
        };
        if matches!(
            effect,
            Some(Decision::Edit(Effect {
                edit: Edit::None,
                panel: Panel::Hide
            }))
        ) {
            editor.collection = None;
            let popup = editor.popup.take();
            drop(slot);
            drop(popup);
            return;
        }
        let ctx = editor.context.clone();
        let generation = self.generation.get();
        let serial = self.serial.get();
        let host = self.clone();
        drop(slot);
        let _ = request(
            &ctx,
            self.id.get(),
            TF_ES_ASYNC
                | if effect.is_some() {
                    TF_ES_READWRITE
                } else {
                    TF_ES_READ
                },
            move |ec| {
                if generation != host.generation.get() || serial != host.serial.get() {
                    return Ok(());
                }
                let Some(mut editor) = host.editor.take() else {
                    return Ok(());
                };
                let ctx = &editor.context;
                if editor.ended.get() {
                    return Ok(());
                }
                let caret = selection(ctx, ec)?;
                if bypass(ctx, ec, &caret)? || !unsafe { caret.IsEmpty(ec)? }.as_bool() {
                    editor.close(host.id.get());
                    return Ok(());
                }
                let range = match &editor.composition {
                    Some(comp) => unsafe {
                        let range = comp.GetRange()?;
                        if !range.IsEqualEnd(ec, &caret, TF_ANCHOR_END)?.as_bool() {
                            editor.close(host.id.get());
                            return Ok(());
                        }
                        range
                    },
                    None => caret,
                };
                if let Some(effect) = effect {
                    let classic =
                        if unsafe { ctx.GetStatus()?.dwStaticFlags & TF_SS_TRANSITORY != 0 } {
                            crate::classic::Classic::focused()
                        } else {
                            None
                        };
                    let field = snapshot(&range, ec, classic)?;
                    if editor.session.context.before.as_ref() != Some(&field.surrounding_text) {
                        editor.close(host.id.get());
                        return Ok(());
                    }
                    editor.apply(&host, ec, range, field, &Cell::new(false), effect)?;
                } else {
                    // A window move can change both the caret rect and DPI
                    // without a key event. Preserve the menu and its deadline.
                    if let Some(popup) = &mut editor.popup
                        && popup.refresh(&editor.theme, ctx, ec, &range).is_err()
                    {
                        editor.popup = None;
                        editor.collection = None;
                    }
                }
                if host.generation.get() == generation && host.serial.get() == serial {
                    host.editor.replace(Some(editor));
                }
                Ok(())
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_scope_is_only_accepted_in_an_unmasked_notepad_document() {
        let rich = "RichEditD2DPT";
        let doc = ES_MULTILINE | ES_NOHIDESEL;
        assert!(allow_missing_scope(E_FAIL, rich, "Notepad", doc, false));
        for style in [0, doc | ES_PASSWORD, doc | ES_READONLY] {
            assert!(!allow_missing_scope(E_FAIL, rich, "Notepad", style, false));
        }
        assert!(!allow_missing_scope(E_FAIL, rich, "Notepad", doc, true));
        assert!(!allow_missing_scope(
            E_ACCESSDENIED,
            rich,
            "Notepad",
            doc,
            false
        ));
        assert!(!allow_missing_scope(E_FAIL, rich, "Other", doc, false));
        assert!(!allow_missing_scope(E_FAIL, "Edit", "Notepad", doc, false));
    }

    #[test]
    fn deletion_counts_scalars_instead_of_utf16_units() {
        assert_eq!(suffix("前😊字", 2).unwrap().encode_utf16().count(), 3);
        assert_eq!(suffix("前😊字", 1).unwrap(), "字");
        assert!(suffix("前😊字", 4).is_err());
        assert_eq!(suffix("", 0).unwrap(), "");
    }

    #[test]
    fn prefix_only_trims_a_split_leading_surrogate() {
        assert_eq!(decode_prefix(&[0xde0a, 0x5b57]).unwrap(), "字");
        assert!(decode_prefix(&[0x5b57, 0xd83d]).is_err());
    }
}
