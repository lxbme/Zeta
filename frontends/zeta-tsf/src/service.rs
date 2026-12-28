use crate::{
    keys,
    registration::Lifetime,
    text::{Editor, request},
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use windows::{
    Win32::{Foundation::*, UI::TextServices::*},
    core::*,
};

const UNDO: GUID = GUID::from_u128(0x9b88c60a_c2a2_4882_8b32_e30eb1582b45);
const UNDO_KEY: TF_PRESERVEDKEY = TF_PRESERVEDKEY {
    uVKey: 8,
    uModifiers: TF_MOD_ALT,
};
struct Connection {
    keys: ITfKeystrokeMgr,
    source: ITfSource,
    _timer: crate::events::Wakeup,
    cookie: u32,
    id: u32,
}

#[derive(Default)]
pub struct Host {
    pub generation: Cell<u64>,
    pub editor: RefCell<Option<Editor>>,
    pub theme: RefCell<zeta_theme::live::LiveTheme>,
    pub id: Cell<u32>,
    pub serial: Cell<u64>,
}

impl Host {
    pub fn reset(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        let editor = self.editor.take();
        if let Some(editor) = editor {
            editor.close(self.id.get());
        }
    }
}

#[implement(
    ITfTextInputProcessorEx,
    ITfKeyEventSink,
    ITfThreadMgrEventSink,
    Agile = false
)]
#[derive(Default)]
pub struct Service {
    connection: RefCell<Option<Connection>>,
    host: Rc<Host>,
    eaten: RefCell<std::collections::HashSet<usize>>,
    _lifetime: Lifetime,
}

impl ITfTextInputProcessor_Impl for Service_Impl {
    fn Activate(&self, mgr: Ref<ITfThreadMgr>, id: u32) -> Result<()> {
        self.ActivateEx(mgr, id, 0)
    }

    fn Deactivate(&self) -> Result<()> {
        let connection = self.connection.take();
        self.host.reset();
        self.host.id.set(0);
        self.eaten.borrow_mut().clear();
        if let Some(c) = connection {
            unsafe {
                let _ = c.keys.UnpreserveKey(&UNDO, &UNDO_KEY);
                let _ = c.keys.UnadviseKeyEventSink(c.id);
                c.source.UnadviseSink(c.cookie)?;
            }
        }
        Ok(())
    }
}

impl ITfTextInputProcessorEx_Impl for Service_Impl {
    fn ActivateEx(&self, mgr: Ref<ITfThreadMgr>, id: u32, flags: u32) -> Result<()> {
        self.Deactivate()?;
        if flags & TF_TMF_SECUREMODE != 0 {
            return Ok(());
        }
        let mgr = mgr.ok()?;
        let keys: ITfKeystrokeMgr = mgr.cast()?;
        let source: ITfSource = mgr.cast()?;
        let timer = crate::events::Wakeup::new(&self.host)?;
        let sink = self.to_interface::<ITfThreadMgrEventSink>();
        let keyboard = self.to_interface::<ITfKeyEventSink>();
        unsafe {
            let cookie = source.AdviseSink(&ITfThreadMgrEventSink::IID, &sink)?;
            if let Err(error) = keys.AdviseKeyEventSink(id, &keyboard, true) {
                let _ = source.UnadviseSink(cookie);
                return Err(error);
            }
            let _ = keys.PreserveKey(
                id,
                &UNDO,
                &UNDO_KEY,
                &"Zeta".encode_utf16().collect::<Vec<_>>(),
            );
            self.host.id.set(id);
            self.connection.replace(Some(Connection {
                keys,
                source,
                cookie,
                id,
                _timer: timer,
            }));
        }
        Ok(())
    }
}

impl ITfThreadMgrEventSink_Impl for Service_Impl {
    fn OnInitDocumentMgr(&self, _: Ref<ITfDocumentMgr>) -> Result<()> {
        Ok(())
    }
    fn OnUninitDocumentMgr(&self, _: Ref<ITfDocumentMgr>) -> Result<()> {
        Ok(())
    }
    fn OnSetFocus(&self, _: Ref<ITfDocumentMgr>, _: Ref<ITfDocumentMgr>) -> Result<()> {
        self.host.reset();
        Ok(())
    }
    fn OnPushContext(&self, _: Ref<ITfContext>) -> Result<()> {
        self.host.reset();
        Ok(())
    }
    fn OnPopContext(&self, _: Ref<ITfContext>) -> Result<()> {
        self.host.reset();
        Ok(())
    }
}

impl ITfKeyEventSink_Impl for Service_Impl {
    fn OnSetFocus(&self, foreground: BOOL) -> Result<()> {
        if !foreground.as_bool() {
            self.host.reset();
            self.eaten.borrow_mut().clear();
        }
        Ok(())
    }

    fn OnTestKeyDown(&self, ctx: Ref<ITfContext>, w: WPARAM, l: LPARAM) -> Result<BOOL> {
        // Win32 may suppress native delivery as soon as TestKeyDown says
        // yes. Decide here, but never mutate the document during a probe.
        self.dispatch(ctx, w, l, true)
    }

    fn OnKeyDown(&self, ctx: Ref<ITfContext>, w: WPARAM, l: LPARAM) -> Result<BOOL> {
        self.dispatch(ctx, w, l, false)
    }
    fn OnTestKeyUp(&self, _: Ref<ITfContext>, w: WPARAM, l: LPARAM) -> Result<BOOL> {
        // Modifier-only dictation shortcuts leave the native modifier down
        // and up intact, so ordinary shortcuts never require synthetic keys.
        if let Some(key) = keys::translate(w, l).filter(|k| k.physical.is_modifier())
            && let Some(editor) = self.host.editor.borrow_mut().as_mut()
        {
            editor.release(key.physical);
        }
        Ok(self.eaten.borrow().contains(&w.0).into())
    }
    fn OnKeyUp(&self, _: Ref<ITfContext>, w: WPARAM, l: LPARAM) -> Result<BOOL> {
        let eaten = self.eaten.borrow_mut().remove(&w.0);
        if eaten
            && let Some(key) = keys::translate(w, l)
            && let Some(editor) = self.host.editor.borrow_mut().as_mut()
        {
            editor.release(key.physical);
        }
        Ok(eaten.into())
    }
    fn OnPreservedKey(&self, ctx: Ref<ITfContext>, guid: *const GUID) -> Result<BOOL> {
        if guid.is_null() || unsafe { *guid } != UNDO {
            return Ok(false.into());
        }
        self.dispatch(ctx, WPARAM(8), LPARAM(1 << 29), false)
    }
}

impl Service_Impl {
    fn dispatch(&self, ctx: Ref<ITfContext>, w: WPARAM, l: LPARAM, probe: bool) -> Result<BOOL> {
        let Some(key) = keys::translate(w, l) else {
            return Ok(false.into());
        };
        let Some(ctx) = ctx.as_ref() else {
            return Ok(false.into());
        };
        let host = self.host.clone();
        if l.0 & (1 << 30) != 0 && self.eaten.borrow().contains(&w.0) && !key.logical.is_input() {
            return Ok(true.into());
        }
        host.serial.set(host.serial.get().wrapping_add(1));
        let handled = Rc::new(Cell::new(false));
        let result = handled.clone();
        let context = ctx.clone();
        let generation = host.generation.get();
        let status = request(
            ctx,
            host.id.get(),
            TF_ES_SYNC | if probe { TF_ES_READ } else { TF_ES_READWRITE },
            move |ec| {
                if generation != host.generation.get() {
                    return Ok(());
                }
                // Never hold a RefCell borrow across a TSF call. The editor may
                // change focus or destroy the context while applying the edit.
                let mut editor = host.editor.take();
                if editor.as_ref().is_some_and(|e| e.context != context)
                    && let Some(old) = editor.take()
                {
                    old.close(host.id.get());
                }
                if let Some(e) = Editor::process(&host, &context, ec, key, editor, &result, probe)?
                {
                    if generation == host.generation.get() {
                        host.editor.replace(Some(e));
                    } else {
                        e.close(host.id.get());
                    }
                }
                Ok(())
            },
        );
        if status.is_err() {
            self.host.reset();
        }
        if !probe && handled.get() {
            self.eaten.borrow_mut().insert(w.0);
        } else {
            self.eaten.borrow_mut().remove(&w.0);
        }
        Ok(handled.get().into())
    }
}
