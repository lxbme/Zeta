use ::cairo::{
    Antialias, FontOptions, Format, HintMetrics, HintStyle, ImageSurface, LineCap, LineJoin,
};
use anyhow::Result;
use pango::FontDescription;
pub use pango::{Layout, Weight};
pub use pangocairo::functions::show_layout;

pub struct Context {
    cr: ::cairo::Context,
    surface: ImageSurface,
}
impl std::ops::Deref for Context {
    type Target = ::cairo::Context;
    fn deref(&self) -> &Self::Target {
        &self.cr
    }
}
impl Context {
    pub fn new(w: i32, h: i32, scale_f: f64) -> Result<Self> {
        let surface = ImageSurface::create(Format::ARgb32, w, h)?;
        let cr = ::cairo::Context::new(&surface)?;
        let mut fopts = FontOptions::new()?;
        fopts.set_antialias(Antialias::Gray);
        fopts.set_hint_style(HintStyle::Slight);
        fopts.set_hint_metrics(HintMetrics::On);
        cr.set_font_options(&fopts);
        cr.scale(scale_f, scale_f);
        cr.set_operator(::cairo::Operator::Clear);
        cr.paint()?;
        cr.set_operator(::cairo::Operator::Over);
        Ok(Self { cr, surface })
    }
    pub fn resize(self, w: i32, h: i32) -> Result<Self> {
        Self::new(w, h, self.cr.matrix().xx())
    }
    pub fn pixels(mut self) -> Result<Vec<u8>> {
        drop(self.cr);
        self.surface.flush();
        Ok(self.surface.data()?.to_vec())
    }
}

pub fn round_stroke(cr: &Context) {
    cr.set_line_cap(LineCap::Round);
    cr.set_line_join(LineJoin::Round);
}

pub fn baseline(lay: &Layout) -> f64 {
    lay.baseline() as f64 / pango::SCALE as f64
}
pub fn ink(lay: &Layout) -> super::Ink {
    let r = lay.pixel_extents().0;
    super::Ink {
        x: r.x(),
        y: r.y(),
        width: r.width(),
        height: r.height(),
    }
}

pub fn make_layout(
    cr: &Context,
    font_family: &str,
    pt_size: f64,
    weight: pango::Weight,
    text: &str,
) -> pango::Layout {
    let layout = pangocairo::functions::create_layout(cr);
    let mut desc = FontDescription::from_string(font_family);
    desc.set_size((pt_size * pango::SCALE as f64).round() as i32);
    desc.set_weight(weight);
    layout.set_font_description(Some(&desc));
    layout.set_text(text);
    layout
}

pub fn preview(cr: &Context, family: &str, size: f64, text: &str, width: i32) -> Layout {
    let lay = make_layout(cr, family, size, Weight::Normal, text);
    lay.set_single_paragraph_mode(true);
    lay.set_ellipsize(pango::EllipsizeMode::Start);
    lay.set_width(width * pango::SCALE);
    lay
}
pub fn timer(cr: &Context, family: &str, size: f64, text: &str) -> Layout {
    let lay = make_layout(cr, family, size, Weight::Medium, text);
    let attrs = pango::AttrList::new();
    attrs.insert(pango::AttrFontFeatures::new("tnum"));
    lay.set_attributes(Some(&attrs));
    lay
}

pub fn key_layout(cr: &Context, family: &str, pt: f64, label: &str) -> Layout {
    make_layout(cr, family, pt, Weight::Medium, label)
}
