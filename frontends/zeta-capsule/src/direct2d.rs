//! DirectWrite layouts and a Direct2D path sink for the shared capsule painter.
//! Coordinates are DIPs. Scaling happens only at the render target boundary.
use super::Ink;
use std::{
    cell::{Cell, OnceCell, RefCell},
    mem::ManuallyDrop,
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{
            Direct2D::{Common::*, *},
            DirectWrite::*,
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            Gdi::*,
        },
    },
    core::*,
};
use windows_numerics::{Matrix3x2, Vector2};

pub struct Surface {
    pixels: *mut u8,
    len: usize,
    pub dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
}
impl Surface {
    pub fn new(size: SIZE) -> Result<Self> {
        unsafe {
            if !(1..=32768).contains(&size.cx) || !(1..=8192).contains(&size.cy) {
                return Err(E_INVALIDARG.into());
            }
            let len = size.cx as usize * size.cy as usize * 4;
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: size.cx,
                    biHeight: -size.cy,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut pixels = std::ptr::null_mut();
            let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut pixels, None, 0)?;
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                let _ = DeleteObject(bitmap.into());
                return Err(E_FAIL.into());
            }
            let previous = SelectObject(dc, bitmap.into());
            if previous.is_invalid() || pixels.is_null() {
                let _ = DeleteDC(dc);
                let _ = DeleteObject(bitmap.into());
                return Err(E_FAIL.into());
            }
            Ok(Self {
                pixels: pixels.cast(),
                len,
                dc,
                bitmap,
                previous,
            })
        }
    }
    pub fn copy_from(&mut self, bytes: &[u8]) -> Result<()> {
        if bytes.len() != self.len {
            return Err(E_INVALIDARG.into());
        }
        // A top-down, 32-bit DIB has exactly four bytes per pixel, with no row padding.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.pixels, self.len);
        }
        Ok(())
    }
}
impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

#[derive(Clone, Copy, Default)]
struct State {
    color: D2D1_COLOR_F,
    line_width: f32,
    rounded: bool,
    dx: f64,
    dy: f64,
    layers: usize,
}

enum Op {
    Move(Vector2),
    Line(Vector2),
    Curve(D2D1_BEZIER_SEGMENT),
    Close,
    Break,
}

pub struct Context {
    paths: ID2D1Factory,
    fonts: IDWriteFactory,
    family: OnceCell<Family>,
    target: ID2D1DCRenderTarget,
    surface: Surface,
    brush: ID2D1SolidColorBrush,
    round: ID2D1StrokeStyle,
    scale: f32,
    state: Cell<State>,
    saved: RefCell<Vec<State>>,
    path: RefCell<Vec<Op>>,
    error: Cell<Option<Error>>,
}

impl Context {
    pub fn new(w: i32, h: i32, scale: f64) -> Result<Self> {
        let scale = scale as f32;
        unsafe {
            let fonts = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let paths: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let target = paths.CreateDCRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                ..Default::default()
            })?;
            let surface = Surface::new(SIZE { cx: w, cy: h })?;
            target.BindDC(
                surface.dc,
                &RECT {
                    right: w,
                    bottom: h,
                    ..Default::default()
                },
            )?;
            target.SetDpi(96. * scale, 96. * scale);
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let round = paths.CreateStrokeStyle(
                &D2D1_STROKE_STYLE_PROPERTIES {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    miterLimit: 10.,
                    ..Default::default()
                },
                None,
            )?;
            let brush = target.CreateSolidColorBrush(&D2D1_COLOR_F::default(), None)?;
            target.BeginDraw();
            target.Clear(Some(&D2D1_COLOR_F::default()));
            Ok(Self {
                paths,
                fonts,
                family: OnceCell::new(),
                target,
                surface,
                brush,
                round,
                scale,
                state: Cell::new(State {
                    line_width: 2.,
                    ..Default::default()
                }),
                saved: RefCell::default(),
                path: RefCell::default(),
                error: Cell::default(),
            })
        }
    }

    pub fn resize(mut self, w: i32, h: i32) -> Result<Self> {
        unsafe {
            self.target.EndDraw(None, None)?;
            if let Some(error) = self.error.take() {
                return Err(error);
            }
            let surface = Surface::new(SIZE { cx: w, cy: h })?;
            self.target.BindDC(
                surface.dc,
                &RECT {
                    right: w,
                    bottom: h,
                    ..Default::default()
                },
            )?;
            self.surface = surface;
            self.target.BeginDraw();
            self.target.Clear(Some(&D2D1_COLOR_F::default()));
        }
        Ok(self)
    }
    pub fn pixels(self) -> Result<Vec<u8>> {
        unsafe {
            self.target.EndDraw(None, None)?;
            if let Some(error) = self.error.take() {
                return Err(error);
            }
            // EndDraw has flushed the DC. Copy before the DIB is deselected and freed.
            Ok(std::slice::from_raw_parts(self.surface.pixels, self.surface.len).to_vec())
        }
    }

    pub fn save(&self) -> Result<()> {
        self.saved.borrow_mut().push(self.state.get());
        Ok(())
    }
    pub fn restore(&self) -> Result<()> {
        let prev = self.saved.borrow_mut().pop().ok_or(E_UNEXPECTED)?;
        for _ in prev.layers..self.state.get().layers {
            unsafe {
                self.target.PopLayer();
            }
        }
        self.state.set(prev);
        Ok(())
    }
    pub fn translate(&self, x: f64, y: f64) {
        let state = self.state.get();
        self.state.set(State {
            dx: state.dx + x,
            dy: state.dy + y,
            ..state
        });
    }
    fn point(&self, x: f64, y: f64) -> Vector2 {
        let s = self.state.get();
        Vector2 {
            X: (x + s.dx) as f32,
            Y: (y + s.dy) as f32,
        }
    }
    pub fn set_source_rgba(&self, r: f64, g: f64, b: f64, a: f64) {
        let color = D2D1_COLOR_F {
            r: r as f32,
            g: g as f32,
            b: b as f32,
            a: a as f32,
        };
        self.state.set(State {
            color,
            ..self.state.get()
        });
    }
    fn ink(&self) -> &ID2D1SolidColorBrush {
        unsafe {
            self.brush.SetColor(&self.state.get().color);
        }
        &self.brush
    }
    pub fn set_line_width(&self, width: f64) {
        self.state.set(State {
            line_width: width as f32,
            ..self.state.get()
        });
    }
    pub fn new_path(&self) {
        self.path.borrow_mut().clear();
    }
    pub fn new_sub_path(&self) {
        self.path.borrow_mut().push(Op::Break);
    }
    pub fn close_path(&self) {
        self.path.borrow_mut().push(Op::Close);
    }
    pub fn move_to(&self, x: f64, y: f64) {
        self.path.borrow_mut().push(Op::Move(self.point(x, y)));
    }
    pub fn line_to(&self, x: f64, y: f64) {
        self.path.borrow_mut().push(Op::Line(self.point(x, y)));
    }
    pub fn curve_to(&self, x: f64, y: f64, a: f64, b: f64, u: f64, v: f64) {
        self.path.borrow_mut().push(Op::Curve(D2D1_BEZIER_SEGMENT {
            point1: self.point(x, y),
            point2: self.point(a, b),
            point3: self.point(u, v),
        }));
    }
    pub fn rectangle(&self, x: f64, y: f64, w: f64, h: f64) {
        self.move_to(x, y);
        self.line_to(x + w, y);
        self.line_to(x + w, y + h);
        self.line_to(x, y + h);
        self.close_path();
    }
    pub fn arc(&self, x: f64, y: f64, r: f64, from: f64, to: f64) {
        // Cubic segments of at most a quarter turn also cover full circles
        // and zero-radius corners, both ambiguous as a single endpoint arc.
        let n = ((to - from) / std::f64::consts::FRAC_PI_2).ceil().max(1.) as usize;
        let step = (to - from) / n as f64;
        let k = 4. / 3. * (step / 4.).tan() * r;
        self.line_to(x + r * from.cos(), y + r * from.sin());
        for i in 0..n {
            let a = from + step * i as f64;
            let b = a + step;
            let (ax, ay) = (x + r * a.cos(), y + r * a.sin());
            let (bx, by) = (x + r * b.cos(), y + r * b.sin());
            self.curve_to(
                ax - k * a.sin(),
                ay + k * a.cos(),
                bx + k * b.sin(),
                by - k * b.cos(),
                bx,
                by,
            );
        }
    }
    fn geometry(&self) -> Result<ID2D1PathGeometry> {
        unsafe {
            let geometry = self.paths.CreatePathGeometry()?;
            let sink = geometry.Open()?;
            sink.SetFillMode(D2D1_FILL_MODE_WINDING);
            let mut open = false;
            for op in self.path.borrow().iter() {
                if open && matches!(op, Op::Move(_) | Op::Break | Op::Close) {
                    sink.EndFigure(if matches!(op, Op::Close) {
                        D2D1_FIGURE_END_CLOSED
                    } else {
                        D2D1_FIGURE_END_OPEN
                    });
                    open = false;
                }
                match op {
                    Op::Line(p) if open => sink.AddLine(*p),
                    Op::Line(p) | Op::Move(p) => {
                        sink.BeginFigure(*p, D2D1_FIGURE_BEGIN_FILLED);
                        open = true;
                    }
                    Op::Curve(c) => sink.AddBezier(c),
                    Op::Break | Op::Close => {}
                }
            }
            if open {
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
            }
            sink.Close()?;
            Ok(geometry)
        }
    }
    pub fn fill_preserve(&self) -> Result<()> {
        unsafe {
            self.target
                .FillGeometry(&self.geometry()?, self.ink(), None);
        }
        Ok(())
    }
    pub fn fill(&self) -> Result<()> {
        let r = self.fill_preserve();
        self.new_path();
        r
    }
    pub fn stroke(&self) -> Result<()> {
        let state = self.state.get();
        unsafe {
            self.target.DrawGeometry(
                &self.geometry()?,
                self.ink(),
                state.line_width,
                state.rounded.then_some(&self.round),
            );
        }
        self.new_path();
        Ok(())
    }

    fn push_clip(&self) -> Result<()> {
        let mask = self.geometry()?.cast()?;
        let layer = unsafe { self.target.CreateLayer(None)? };
        let mut params = D2D1_LAYER_PARAMETERS {
            geometricMask: ManuallyDrop::new(Some(mask)),
            opacity: 1.,
            maskTransform: Matrix3x2::identity(),
            contentBounds: D2D_RECT_F {
                right: 32768.,
                bottom: 8192.,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            self.target.PushLayer(&params, &layer);
            ManuallyDrop::drop(&mut params.geometricMask);
        }
        let state = self.state.get();
        self.state.set(State {
            layers: state.layers + 1,
            ..state
        });
        Ok(())
    }
    pub fn clip(&self) {
        if let Err(e) = self.push_clip() {
            self.error.set(Some(e));
        }
        self.new_path();
    }
}

pub fn round_stroke(cr: &Context) {
    cr.state.set(State {
        rounded: true,
        ..cr.state.get()
    });
}

#[derive(Clone, Copy)]
pub enum Weight {
    Normal,
    Medium,
    Keycap,
}

#[derive(Default)]
pub struct Layout {
    layout: Option<IDWriteTextLayout>,
    size: (i32, i32),
    ink: Ink,
    baseline: f64,
    offset: f32,
    key: Option<(char, f64)>,
}
impl Layout {
    pub fn pixel_size(&self) -> (i32, i32) {
        self.size
    }
}
pub fn baseline(lay: &Layout) -> f64 {
    lay.baseline
}
pub fn ink(lay: &Layout) -> Ink {
    lay.ink
}
pub fn show_layout(cr: &Context, lay: &Layout) {
    let pos = cr.path.borrow_mut().pop();
    if let Some(layout) = &lay.layout
        && let Some(Op::Move(mut pos)) = pos
    {
        let top = pos.Y as f64;
        pos.Y += lay.offset;
        unsafe {
            cr.target
                .DrawTextLayout(pos, layout, cr.ink(), D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
        if let Some((symbol, em)) = lay.key {
            let x = pos.X as f64 + lay.size.0 as f64;
            let cy = top + lay.size.1 as f64 / 2.;
            if let Err(error) = key_symbol(cr, x, cy, symbol, em) {
                cr.error.set(Some(error));
            }
        }
    }
}

pub fn key_layout(cr: &Context, family: &str, pt: f64, text: &str) -> Layout {
    make_layout(cr, family, pt, Weight::Keycap, text)
}
fn key_symbol(cr: &Context, right: f64, cy: f64, symbol: char, em: f64) -> Result<()> {
    let u = em / 14.;
    cr.save()?;
    round_stroke(cr);
    cr.set_line_width(1.22 * u);
    cr.translate(right - u, cy);
    if symbol == '↵' {
        cr.move_to(-u, -4.25 * u);
        cr.line_to(-u, 1.5 * u);
        cr.line_to(-8. * u, 1.5 * u);
        cr.stroke()?;
        cr.move_to(-7.8 * u, -1.6 * u);
        cr.line_to(-11. * u, 1.5 * u);
        cr.line_to(-7.8 * u, 4.6 * u);
        cr.close_path();
        cr.fill_preserve()?;
    } else {
        cr.move_to(-10. * u, -4.6 * u);
        cr.line_to(-0.8 * u, -4.6 * u);
        cr.line_to(-0.8 * u, 4.6 * u);
        cr.line_to(-10. * u, 4.6 * u);
        cr.line_to(-14.5 * u, 0.);
        cr.close_path();
        cr.move_to(-8.1 * u, -2.4 * u);
        cr.line_to(-3.3 * u, 2.4 * u);
        cr.move_to(-3.3 * u, -2.4 * u);
        cr.line_to(-8.1 * u, 2.4 * u);
    }
    cr.stroke()?;
    cr.restore()
}

#[test]
fn shortcut_width_rounds_once_at_fractional_dpi() {
    let device = Context::new(1, 1, 1.0).unwrap();
    let scaled = Context::new(1, 1, 1.5).unwrap();
    // Both layouts have the same em size in device pixels. Reserving space
    // for the modifier and its symbol separately can add an extra DIP.
    for label in ["Tab", "Alt ⌫", "Alt ↵"] {
        let width = |cr, pt| key_layout(cr, "Noto Sans CJK SC", pt, label).pixel_size().0;
        let physical = width(&device, 10.5 * 1.5);
        assert!(physical > 0);
        assert_eq!(width(&scaled, 10.5), (physical * 2 + 2) / 3, "{label}");
    }
}

struct Family {
    name: HSTRING,
    ascent: f64,
    descent: f64,
}
fn family(factory: &IDWriteFactory, names: &str) -> Result<Family> {
    unsafe {
        let mut fonts = None;
        factory.GetSystemFontCollection(&mut fonts, false)?;
        let fonts = fonts.ok_or(E_FAIL)?;
        for name in names.split(',').map(str::trim).chain([
            "Microsoft YaHei UI",
            "Microsoft YaHei",
            "Segoe UI",
        ]) {
            let name = HSTRING::from(name);
            let mut index = 0;
            let mut exists = BOOL::default();
            fonts.FindFamilyName(&name, &mut index, &mut exists)?;
            if exists.as_bool() {
                let font = fonts.GetFontFamily(index)?.GetFirstMatchingFont(
                    DWRITE_FONT_WEIGHT_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    DWRITE_FONT_STYLE_NORMAL,
                )?;
                let mut m = DWRITE_FONT_METRICS::default();
                font.GetMetrics(&mut m);
                let units = f64::from(m.designUnitsPerEm.max(1));
                let mut ascent = f64::from(m.ascent) / units;
                let mut descent = f64::from(m.descent) / units;
                // Preserve the preset's Noto Sans CJK line box on a clean
                // Windows install where only a fallback face is available.
                if names.contains("Noto Sans CJK SC") && !names.split(',').any(|s| name == s.trim())
                {
                    ascent = 1.160;
                    descent = 0.288;
                }
                return Ok(Family {
                    name,
                    ascent,
                    descent,
                });
            }
        }
    }
    Err(E_FAIL.into())
}

fn layout(
    cr: &Context,
    names: &str,
    pt: f64,
    weight: Weight,
    text: &str,
    tabular: bool,
) -> Result<Layout> {
    let em = pt * 96. / 72.;
    let keycap = matches!(weight, Weight::Keycap);
    // DirectWrite fallback fonts have inconsistent shortcut symbols.
    // Draw these as paths and reserve their advance alongside the label.
    let (text, key) = match (keycap, text.chars().last()) {
        (true, Some(symbol @ ('↵' | '⌫'))) => {
            (&text[..text.len() - symbol.len_utf8()], Some((symbol, em)))
        }
        _ => (text, None),
    };
    let chars: Vec<u16> = text.encode_utf16().collect();
    let weight = match weight {
        Weight::Normal => DWRITE_FONT_WEIGHT_NORMAL,
        Weight::Medium | Weight::Keycap => DWRITE_FONT_WEIGHT_MEDIUM,
    };
    unsafe {
        if cr.family.get().is_none() {
            let _ = cr.family.set(family(&cr.fonts, names)?);
        }
        let font = cr.family.get().ok_or(E_FAIL)?;
        // Like Pango with hinted metrics, round ascent and descent separately.
        let baseline = (font.ascent * em).ceil();
        let height = baseline + (font.descent * em).ceil();
        let format = cr.fonts.CreateTextFormat(
            &font.name,
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            em as f32,
            w!("zh-CN"),
        )?;
        format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        let layout = cr
            .fonts
            .CreateGdiCompatibleTextLayout(&chars, &format, 32768., 8192., cr.scale, None, true)?;
        // Pango shapes each label before snapping cluster advances to
        // device pixels. GDI rounds the individual letters before kerning.
        let key_width_px = if keycap && !chars.is_empty() {
            let natural = cr.fonts.CreateTextLayout(&chars, &format, 32768., 8192.)?;
            natural.cast::<IDWriteTextLayout1>()?.SetPairKerning(
                true,
                DWRITE_TEXT_RANGE {
                    startPosition: 0,
                    length: chars.len() as u32,
                },
            )?;
            let mut clusters = vec![DWRITE_CLUSTER_METRICS::default(); chars.len()];
            let mut count = 0;
            natural.GetClusterMetrics(Some(&mut clusters), &mut count)?;
            let px = clusters[..count as usize]
                .iter()
                .map(|c| (c.width * cr.scale).round())
                .sum::<f32>();
            Some(px)
        } else {
            None
        };
        if tabular {
            let ty = cr.fonts.CreateTypography()?;
            ty.AddFontFeature(DWRITE_FONT_FEATURE {
                nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                parameter: 1,
            })?;
            layout.SetTypography(
                &ty,
                DWRITE_TEXT_RANGE {
                    startPosition: 0,
                    length: chars.len() as u32,
                },
            )?;
        }
        let mut metrics = DWRITE_TEXT_METRICS::default();
        layout.GetMetrics(&mut metrics)?;
        // Snap in physical pixels, then round the complete keycap once.
        // At fractional DPI the two parts can share a logical pixel.
        let width = if keycap {
            let icon = match key {
                Some(('↵', em)) => em,
                Some((_, em)) => em * 1.2,
                None => 0.,
            };
            (key_width_px.unwrap_or_default() + (icon as f32 * cr.scale).round()) / cr.scale
        } else {
            metrics.widthIncludingTrailingWhitespace
        };
        let mut count = 0;
        let mut lines = vec![DWRITE_LINE_METRICS::default(); metrics.lineCount.max(1) as usize];
        layout.GetLineMetrics(Some(&mut lines), &mut count)?;
        let overhang = layout.GetOverhangMetrics()?;
        let offset = baseline as f32 - lines[0].baseline;
        let x = (-overhang.left).floor() as i32;
        let y = (offset - overhang.top).floor() as i32;
        let ink = Ink {
            x,
            y,
            width: (metrics.layoutWidth + overhang.right).ceil() as i32 - x,
            height: (offset + metrics.layoutHeight + overhang.bottom).ceil() as i32 - y,
        };
        Ok(Layout {
            layout: Some(layout),
            size: (width.ceil() as i32, height as i32),
            ink,
            baseline,
            offset,
            key,
        })
    }
}
fn measured(
    cr: &Context,
    names: &str,
    pt: f64,
    weight: Weight,
    text: &str,
    tabular: bool,
) -> Layout {
    layout(cr, names, pt, weight, text, tabular).unwrap_or_else(|e| {
        cr.error.set(Some(e));
        Layout::default()
    })
}
pub fn make_layout(cr: &Context, names: &str, pt: f64, weight: Weight, text: &str) -> Layout {
    measured(cr, names, pt, weight, text, false)
}
pub fn timer(cr: &Context, names: &str, pt: f64, text: &str) -> Layout {
    measured(cr, names, pt, Weight::Medium, text, true)
}
pub fn preview(cr: &Context, names: &str, pt: f64, text: &str, width: i32) -> Layout {
    let text = text.replace(['\n', '\r'], " ");
    let measure = |s: &str| make_layout(cr, names, pt, Weight::Normal, s);
    let full = measure(&text);
    if full.size.0 <= width {
        return full;
    }
    let offsets: Vec<usize> = text
        .char_indices()
        .map(|(i, _)| i)
        .chain([text.len()])
        .collect();
    let tail = |i: usize| measure(&format!("…{}", &text[offsets[i]..]));
    let i =
        offsets.partition_point(|&offset| measure(&format!("…{}", &text[offset..])).size.0 > width);
    tail(i.min(offsets.len() - 1))
}
