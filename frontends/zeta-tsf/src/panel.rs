//! Place the shared capsule next to the caret without taking focus.
use std::time::{Duration, Instant};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        UI::{
            HiDpi::GetDpiForWindow, Input::KeyboardAndMouse::GetFocus, TextServices::*,
            WindowsAndMessaging::*,
        },
    },
    core::*,
};
use zeta_frontend::{Panel, popup::PopupContent};
use zeta_theme::Snapshot;

pub fn caret(ctx: &ITfContext, ec: u32, range: &ITfRange) -> Result<RECT> {
    unsafe {
        let mut rect = RECT::default();
        let mut clipped = BOOL::default();
        if let Ok(view) = ctx.GetActiveView()
            && let Ok(end) = range.Clone()
            && end.Collapse(ec, TF_ANCHOR_END).is_ok()
            && view.GetTextExt(ec, &end, &mut rect, &mut clipped).is_ok()
            && !clipped.as_bool()
            && rect.bottom > rect.top
        {
            return Ok(rect);
        }
        let mut gui = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if GetGUIThreadInfo(0, &mut gui).is_ok()
            && !gui.hwndCaret.is_invalid()
            && gui.hwndCaret == GetFocus()
            && gui.rcCaret.bottom > gui.rcCaret.top
        {
            let mut origin = POINT::default();
            ClientToScreen(gui.hwndCaret, &mut origin).ok()?;
            let mut rect = gui.rcCaret;
            OffsetRect(&mut rect, origin.x, origin.y).ok()?;
            return Ok(rect);
        }
        // GetCaretPos can succeed with (0, 0) even without a system caret.
        Err(TF_E_NOLAYOUT.into())
    }
}

fn choose_anchor(current: Option<RECT>, before: Option<RECT>) -> Option<(RECT, bool)> {
    current
        .map(|rect| (rect, false))
        .or_else(|| before.map(|rect| (rect, true)))
}

fn place(caret: RECT, work: RECT, size: SIZE, gap: i32) -> POINT {
    let below = caret.bottom + gap;
    let top = if below + size.cy <= work.bottom {
        below
    } else {
        caret.top - size.cy - gap
    };
    POINT {
        x: caret
            .left
            .clamp(work.left, (work.right - size.cx).max(work.left)),
        y: top.clamp(work.top, (work.bottom - size.cy).max(work.top)),
    }
}

fn place_frame(caret: RECT, work: RECT, bare_pixels: [i32; 4]) -> POINT {
    // Only the original popup determines horizontal clamping and the choice
    // of side. Let artwork extend past the work area at a monitor edge.
    let [x, y, cx, cy] = bare_pixels;
    let bar = place(caret, work, SIZE { cx, cy }, 0);
    POINT {
        x: bar.x - x,
        y: bar.y - y,
    }
}

#[derive(PartialEq)]
struct View {
    bounds: RECT,
    dpi: u32,
}

impl View {
    fn current() -> Result<Self> {
        unsafe {
            let editor = GetFocus();
            let mut bounds = RECT::default();
            GetWindowRect(editor, &mut bounds)?;
            Ok(Self {
                bounds,
                dpi: GetDpiForWindow(editor).max(96),
            })
        }
    }
}

pub struct Popup {
    hwnd: HWND,
    content: PopupContent,
    view: View,
    pending_layout: Option<(RECT, Instant)>,
}
impl Drop for Popup {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

pub fn present(
    popup: &mut Option<Popup>,
    panel: Panel,
    theme: &Snapshot,
    ctx: &ITfContext,
    ec: u32,
    range: &ITfRange,
    before: Option<RECT>,
) {
    match panel {
        Panel::Keep => {}
        Panel::Hide => *popup = None,
        Panel::Show(content, _) => {
            let draw = || -> Result<()> {
                if let Some(existing) = popup {
                    existing.content = content;
                } else {
                    *popup = Some(Popup::new(content)?);
                }
                let popup = popup.as_mut().ok_or(E_FAIL)?;
                let (anchor, provisional) =
                    choose_anchor(caret(ctx, ec, range).ok(), before).ok_or(TF_E_NOLAYOUT)?;
                // Chromium can return TS_E_INVALIDPOS while committing, followed
                // by the old layout for several frames. Recheck only this edit.
                popup.pending_layout =
                    provisional.then(|| (anchor, Instant::now() + Duration::from_millis(300)));
                popup.draw(theme, anchor)
            };
            if (draw)().is_err() {
                *popup = None;
            }
        }
    }
}

impl Popup {
    fn new(content: PopupContent) -> Result<Self> {
        let view = View::current()?;
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_NOACTIVATE
                    | WS_EX_TOOLWINDOW
                    | WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST,
                w!("STATIC"),
                w!("Zeta"),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                None,
                None,
            )?;
            Ok(Self {
                hwnd,
                content,
                view,
                pending_layout: None,
            })
        }
    }

    pub fn moved(&self) -> bool {
        View::current().is_ok_and(|current| current != self.view)
    }

    pub fn needs_refresh(&self) -> bool {
        self.pending_layout
            .is_some_and(|(_, until)| Instant::now() < until)
            || self.moved()
    }

    pub fn refresh(
        &mut self,
        theme: &Snapshot,
        ctx: &ITfContext,
        ec: u32,
        range: &ITfRange,
    ) -> Result<()> {
        let measured = caret(ctx, ec, range);
        if let Some((previous, until)) = self.pending_layout
            && Instant::now() < until
            && !self.moved()
            && measured.as_ref().ok().is_none_or(|rect| *rect == previous)
        {
            return Ok(());
        }
        self.pending_layout = None;
        self.draw(theme, measured?)
    }

    fn draw(&mut self, theme: &Snapshot, anchor: RECT) -> Result<()> {
        self.view = View::current()?;
        unsafe {
            let scale = self.view.dpi as f32 / 96.;
            let mut monitor = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            GetMonitorInfoW(
                MonitorFromRect(&anchor, MONITOR_DEFAULTTONEAREST),
                &mut monitor,
            )
            .ok()?;
            let work = monitor.rcWork;
            let scale_120 = (scale * 120.).round() as u32;
            let frame =
                zeta_capsule::render_theme(theme, &self.content, scale_120).map_err(|_| E_FAIL)?;
            let size = SIZE {
                cx: frame.pixel_width,
                cy: frame.pixel_height,
            };
            let mut surface = zeta_capsule::Surface::new(size)?;
            surface.copy_from(&frame.pixels)?;
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
                BlendFlags: 0,
            };
            let position = place_frame(anchor, work, frame.bare_pixels);
            UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&position),
                Some(&size),
                Some(surface.dc),
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )?;
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_post_edit_layout_uses_the_same_edits_caret_until_layout_returns() {
        let previous = RECT {
            left: 3034,
            top: 165,
            right: 3034,
            bottom: 201,
        };
        let actual = RECT {
            left: 3007,
            right: 3007,
            ..previous
        };
        assert_eq!(choose_anchor(None, Some(previous)), Some((previous, true)));
        assert_eq!(
            choose_anchor(Some(actual), Some(previous)),
            Some((actual, false))
        );
        assert_eq!(choose_anchor(None, None), None);
    }

    #[test]
    fn moving_the_focused_editor_invalidates_the_cached_position() -> Result<()> {
        use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;

        // Keep both windows hidden and on this test's own input queue.
        struct Editor(HWND);
        impl Drop for Editor {
            fn drop(&mut self) {
                unsafe {
                    let _ = DestroyWindow(self.0);
                }
            }
        }
        unsafe {
            let editor = Editor(CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("EDIT"),
                PCWSTR::null(),
                WS_POPUP,
                20,
                30,
                320,
                240,
                None,
                None,
                None,
                None,
            )?);
            let _ = SetFocus(Some(editor.0));
            assert_eq!(GetFocus(), editor.0);
            let popup = Popup::new(PopupContent::Hidden)?;
            assert!(!popup.moved());
            SetWindowPos(
                editor.0,
                None,
                180,
                90,
                0,
                0,
                SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER,
            )?;
            assert!(popup.moved());
        }
        Ok(())
    }

    #[test]
    fn art_offsets_cancel_on_both_sides_of_the_caret_and_at_the_screen_edge() {
        let work = RECT {
            left: 0,
            top: 0,
            right: 1280,
            bottom: 720,
        };
        for (left, top, expected) in [(168, 85, (168, 105)), (1210, 662, (880, 602))] {
            let caret = RECT {
                left,
                right: left + 1,
                top,
                bottom: top + 20,
            };
            for (x, y) in [(0, 0), (35, 60), (125, 175)] {
                let p = place_frame(caret, work, [x, y, 400, 60]);
                assert_eq!((p.x + x, p.y + y), expected);
            }
        }
    }

    #[test]
    fn stays_on_the_caret_monitor_and_flips_above_the_taskbar() {
        let work = RECT {
            left: -1920,
            right: 0,
            top: -150,
            bottom: 890,
        };
        let size = SIZE { cx: 545, cy: 60 };
        let caret = RECT {
            left: -25,
            top: 843,
            right: -24,
            bottom: 865,
        };
        let p = place(caret, work, size, 8);
        assert_eq!((p.x, p.y), (-545, 775));
        let caret = RECT {
            left: -1915,
            top: -150,
            right: -1914,
            bottom: -122,
        };
        let p = place(caret, work, size, 8);
        assert_eq!((p.x, p.y), (-1915, -114));
    }
}
