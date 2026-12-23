//! Place the shared capsule next to the caret without taking focus.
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
use zeta_types::ThemeConfig;

fn caret(ctx: &ITfContext, ec: u32, range: &ITfRange) -> Result<RECT> {
    unsafe {
        let mut rect = RECT::default();
        let mut clipped = BOOL::default();
        if let Ok(view) = ctx.GetActiveView()
            && view.GetTextExt(ec, range, &mut rect, &mut clipped).is_ok()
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
            && gui.hwndCaret == GetFocus()
            && gui.rcCaret.bottom > gui.rcCaret.top
        {
            let mut origin = POINT::default();
            ClientToScreen(gui.hwndCaret, &mut origin).ok()?;
            let mut rect = gui.rcCaret;
            OffsetRect(&mut rect, origin.x, origin.y).ok()?;
            return Ok(rect);
        }
        let mut point = POINT::default();
        GetCaretPos(&mut point)?;
        ClientToScreen(GetFocus(), &mut point).ok()?;
        Ok(RECT {
            left: point.x,
            top: point.y,
            right: point.x + 1,
            bottom: point.y + (GetDpiForWindow(GetFocus()).max(96) * 22 / 96) as i32,
        })
    }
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
    theme: &ThemeConfig,
    ctx: &ITfContext,
    ec: u32,
    range: &ITfRange,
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
                popup.as_mut().ok_or(E_FAIL)?.refresh(theme, ctx, ec, range)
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
            })
        }
    }

    pub fn moved(&self) -> bool {
        View::current().is_ok_and(|current| current != self.view)
    }

    pub fn refresh(
        &mut self,
        theme: &ThemeConfig,
        ctx: &ITfContext,
        ec: u32,
        range: &ITfRange,
    ) -> Result<()> {
        let anchor = caret(ctx, ec, range)?;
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
            let (_, _, cx, cy, bytes) =
                zeta_capsule::render_capsule_argb(theme, &self.content, scale_120)
                    .map_err(|_| E_FAIL)?;
            let size = SIZE { cx, cy };
            let mut surface = zeta_capsule::Surface::new(size)?;
            surface.copy_from(&bytes)?;
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
                BlendFlags: 0,
            };
            // The shared capsule already includes its transparent shadow margin.
            let position = place(anchor, work, size, 0);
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
