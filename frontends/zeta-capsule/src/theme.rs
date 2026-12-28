use anyhow::Result;
use image::{RgbaImage, imageops};
use std::{cell::RefCell, collections::HashSet, rc::Rc};
use zeta_theme::{Placement, Scene, Snapshot};
use zeta_types::ThemeConfig;

use super::{AccentKind, PopupContent, render_bare};

/// Logical bounds include the bare native surface and all visible portraits.
pub struct ThemeFrame {
    pub width: i32,
    pub height: i32,
    pub pixel_width: i32,
    pub pixel_height: i32,
    /// Premultiplied BGRA, ordered top to bottom.
    pub pixels: Vec<u8>,
    /// Logical [x, y, width, height] of the panel including heading, excluding shadow and dots.
    pub panel: [i32; 4],
    /// Logical [x, y, width, height] of the undecorated surface in this frame.
    pub bare: [i32; 4],
    /// Exact device-pixel rectangle used for the bar blit. Rounding the
    /// logical rectangle again can move the caret anchor at fractional DPI.
    pub bare_pixels: [i32; 4],
}

/// Route before voice states expand to segments, including errors and retries.
pub fn scene_for(content: &PopupContent) -> Option<Scene> {
    match content {
        PopupContent::Hidden => None,
        PopupContent::Voice(_) => Some(Scene::Voice),
        PopupContent::Candidates { grid: true, .. } => Some(Scene::Grid),
        PopupContent::Candidates { .. } => Some(Scene::Bar),
        PopupContent::Segments { accent, .. } => match accent {
            AccentKind::Normal => Some(Scene::Stream),
            AccentKind::Semantic => Some(Scene::Semantic),
            AccentKind::Privacy => None,
        },
    }
}

/// Timers, heading hints and rendering use the same scene-specific style.
pub fn style_for(snapshot: &Snapshot, content: &PopupContent) -> ThemeConfig {
    match scene_for(content) {
        Some(scene) => snapshot.doc.resolve(scene),
        None => snapshot.doc.base.clone(),
    }
}

pub fn render_theme(
    snapshot: &Snapshot,
    content: &PopupContent,
    scale_120: u32,
) -> Result<ThemeFrame> {
    render_theme_with_row_limit(snapshot, content, scale_120, None)
}

/// Constrain a horizontal row to the space available at the caret. The
/// constraint applies before decorations are positioned and composited.
pub fn render_theme_with_row_limit(
    snapshot: &Snapshot,
    content: &PopupContent,
    scale_120: u32,
    row_limit: Option<i32>,
) -> Result<ThemeFrame> {
    let style = style_for(snapshot, content);
    let frame = render_bare(&style, content, scale_120, snapshot.doc.layout, row_limit)?;
    Ok(match scene_for(content) {
        Some(scene) => compose(frame, snapshot, scene, scale_120),
        None => frame,
    })
}

const MAX_PIXELS: i64 = 4_000_000;
const CACHE_BYTES: usize = 32 * 1024 * 1024;
const CACHE_CAPACITY: usize = 8;

struct Layer<'a> {
    z: i32,
    image: &'a RgbaImage,
    opacity: f64,
    // Keep fractional logical edges until we know the canvas origin and device scale.
    edges: [f64; 4],
}

impl<'a> Layer<'a> {
    fn new(z: i32, image: &'a RgbaImage, pos: &Placement, panel: [i32; 4]) -> Self {
        let [left, top, panel_width, panel_height] = panel.map(f64::from);
        let ratio = f64::from(image.width()) / f64::from(image.height());
        let width = f64::from(pos.width).min(192. * ratio);
        let height = (f64::from(pos.width) / ratio).min(192.);
        let align = if pos.anchor.ends_with("-right") {
            1.
        } else if pos.anchor.ends_with("-center") {
            0.5
        } else {
            0.
        };
        let x = left + (panel_width - width) * align + f64::from(pos.dx);
        let y = top
            + f64::from(pos.dy)
            + if pos.anchor.starts_with("top-") {
                -height
            } else {
                panel_height
            };
        Self {
            z,
            image,
            opacity: pos.opacity,
            edges: [x, y, x + width, y + height],
        }
    }
}

fn compose(mut frame: ThemeFrame, snapshot: &Snapshot, scene: Scene, scale_120: u32) -> ThemeFrame {
    let mut layers: Vec<_> = snapshot
        .doc
        .portraits
        .iter()
        .filter(|layer| layer.visible && layer.scenes.contains(&scene))
        .filter_map(|layer| {
            let pos = layer.placements.get(&scene)?;
            let image = snapshot.assets.get(&layer.asset)?;
            (pos.opacity > 0. && image.width() > 0 && image.height() > 0)
                .then(|| Layer::new(layer.z, image, pos, frame.panel))
        })
        .collect();
    if layers.is_empty() {
        return frame;
    }
    layers.sort_by_key(|l| l.z);

    let (mut left, mut top, mut right, mut bottom) = (0, 0, frame.width, frame.height);
    for layer in &layers {
        let [x1, y1, x2, y2] = layer.edges;
        left = left.min(x1.floor() as i32);
        top = top.min(y1.floor() as i32);
        right = right.max(x2.ceil() as i32);
        bottom = bottom.max(y2.ceil() as i32);
    }

    let scale = f64::from(scale_120.clamp(120, 480)) / 120.;
    let width = right - left;
    let height = bottom - top;
    let pw = (f64::from(width) * scale).ceil() as i32;
    let ph = (f64::from(height) * scale).ceil() as i32;
    if i64::from(pw) * i64::from(ph) > MAX_PIXELS {
        return frame;
    }
    let physical = |layer: &Layer| {
        let [x1, y1, x2, y2] = layer.edges;
        let x = ((x1 - f64::from(left)) * scale).floor() as i32;
        let y = ((y1 - f64::from(top)) * scale).floor() as i32;
        let w = ((x2 - f64::from(left)) * scale).ceil() as i32 - x;
        let h = ((y2 - f64::from(top)) * scale).ceil() as i32 - y;
        [x, y, w, h]
    };
    let layer_pixels: i64 = layers
        .iter()
        .map(|layer| {
            let [_, _, w, h] = physical(layer);
            i64::from(w) * i64::from(h)
        })
        .sum();
    if layer_pixels > MAX_PIXELS {
        return frame;
    }

    // Draw the entire bar exactly once at z=0, including text and page dots.
    let draw = |pixels: &mut [u8], layers: &[Layer]| {
        for layer in layers {
            let [x, y, w, h] = physical(layer);
            let data = scaled_image(layer.image, w as u32, h as u32, layer.opacity);
            blit(pixels, pw, x, y, &data, w, true);
        }
    };
    let (behind, front) = layers.split_at(layers.partition_point(|l| l.z < 0));
    let mut pixels = vec![0; (pw * ph * 4) as usize];
    draw(&mut pixels, behind);
    frame.bare_pixels[0] = (f64::from(-left) * scale).floor() as i32;
    frame.bare_pixels[1] = (f64::from(-top) * scale).floor() as i32;
    blit(
        &mut pixels,
        pw,
        frame.bare_pixels[0],
        frame.bare_pixels[1],
        &frame.pixels,
        frame.pixel_width,
        !behind.is_empty(),
    );
    draw(&mut pixels, front);
    frame.width = width;
    frame.height = height;
    frame.pixel_width = pw;
    frame.pixel_height = ph;
    frame.pixels = pixels;
    frame.bare[0] = -left;
    frame.bare[1] = -top;
    frame.panel[0] -= left;
    frame.panel[1] -= top;
    frame
}

// Both native backends and resized portraits use premultiplied BGRA throughout.
fn blit(dst: &mut [u8], stride: i32, x: i32, y: i32, src: &[u8], width: i32, blend: bool) {
    let start = ((y * stride + x) * 4) as usize;
    for (row, source) in dst[start..]
        .chunks_mut((stride * 4) as usize)
        .zip(src.chunks_exact((width * 4) as usize))
    {
        if !blend {
            row[..source.len()].copy_from_slice(source);
            continue;
        }
        for (d, s) in row
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(source.as_chunks::<4>().0)
        {
            match s[3] {
                0 => continue,
                255 => *d = *s,
                a => {
                    let remaining = 255 - u16::from(a);
                    for k in 0..4 {
                        d[k] = s[k] + ((u16::from(d[k]) * remaining + 127) / 255) as u8;
                    }
                }
            }
        }
    }
}

struct CachedImage {
    source: Rc<RgbaImage>,
    opacity: f64,
    pixels: Rc<RgbaImage>,
}

// Snapshots can replace a file under the same name. Compare source bytes as
// well as geometry to avoid stale frames after a reload or an allocator reuse.
fn scaled_image(source: &RgbaImage, width: u32, height: u32, opacity: f64) -> Rc<RgbaImage> {
    thread_local! {
        static CACHE: RefCell<Vec<CachedImage>> = const { RefCell::new(Vec::new()) };
    }
    CACHE.with_borrow_mut(|cache| {
        if let Some(i) = cache.iter().position(|entry| {
            entry.pixels.dimensions() == (width, height)
                && entry.opacity == opacity
                && entry.source.as_ref() == source
        }) {
            cache[..=i].rotate_right(1);
            return Rc::clone(&cache[0].pixels);
        }
        // Premultiply before filtering to prevent fringes from transparent texels.
        let mut bgra = source.clone();
        for p in bgra.pixels_mut() {
            let [r, g, b, a] = p.0;
            let alpha = (f64::from(a) * opacity).round() as u8;
            let channel = |v: u8| ((u16::from(v) * u16::from(alpha) + 127) / 255) as u8;
            p.0 = [channel(b), channel(g), channel(r), alpha];
        }
        let pixels = Rc::new(imageops::resize(
            &bgra,
            width,
            height,
            imageops::FilterType::Triangle,
        ));
        // Copies of a portrait can use the same source at different scales.
        // Charge each decoded source only once, even at the 16 MiB asset limit.
        let original = cache
            .iter()
            .find(|entry| entry.source.as_ref() == source)
            .map(|entry| Rc::clone(&entry.source))
            .unwrap_or_else(|| Rc::new(source.clone()));
        cache.truncate(CACHE_CAPACITY - 1);
        cache.insert(
            0,
            CachedImage {
                source: original,
                opacity,
                pixels: Rc::clone(&pixels),
            },
        );
        let mut seen = HashSet::new();
        let mut bytes = 0;
        cache.retain(|entry| {
            if seen.insert(Rc::as_ptr(&entry.source)) {
                bytes += entry.source.len();
            }
            bytes += entry.pixels.len();
            bytes <= CACHE_BYTES
        });
        pixels
    })
}
