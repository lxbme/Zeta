use super::*;

pub const BARS: usize = 21;
const ICON: f64 = 16.0;
const WAVE: f64 = (BARS * 4 - 2) as f64;

#[derive(Debug, Clone)]
pub enum VoiceCapsule {
    Recording {
        levels: [u8; BARS],
        seconds: u32,
        remaining: u32,
        local: bool,
        preview: String,
    },
    Waiting {
        frame: u8,
        local: bool,
        preview: String,
    },
    Retry(String),
    Confirm,
    Error(String),
}

// Voice is a lifecycle state, not a separate panel style. Only the dynamic
// meter, timer, destination and live transcript need special content.
#[derive(Debug, Clone)]
pub enum Part {
    Meter([u8; BARS]),
    Spinner(u8),
    Timer(u32, u32),
    Destination(bool),
    Preview(String),
}

impl VoiceCapsule {
    pub(super) fn segments(&self) -> PopupContent {
        use CapsuleSegment::{Divider, Keycap, Text, Voice};
        let mut segments = Vec::new();
        let mut icon = None;
        let mut accent = AccentKind::Normal;
        let label = |text: String| Text {
            text,
            muted: false,
            bold: false,
            strike: false,
            accent: None,
        };
        match self {
            Self::Recording {
                levels,
                seconds,
                remaining,
                local,
                preview,
            } => {
                segments.push(Voice(Part::Meter(*levels)));
                if !preview.is_empty() {
                    segments.push(Voice(Part::Preview(preview.clone())));
                }
                segments.push(Voice(Part::Timer(*seconds, *remaining)));
                segments.push(Divider);
                segments.push(Voice(Part::Destination(*local)));
            }
            Self::Waiting {
                frame,
                local,
                preview,
            } => {
                segments.push(Voice(Part::Spinner(*frame)));
                segments.push(if preview.is_empty() {
                    label("识别中".into())
                } else {
                    Voice(Part::Preview(preview.clone()))
                });
                segments.push(Divider);
                segments.push(Voice(Part::Destination(*local)));
            }
            Self::Confirm => {
                icon = Some(BadgeIcon::Check);
                segments.extend([label("插入".into()), Divider, Keycap("Alt ↵".into())]);
            }
            Self::Retry(reason) | Self::Error(reason) => {
                icon = Some(BadgeIcon::Privacy);
                accent = AccentKind::Privacy;
                if matches!(self, Self::Retry(_)) {
                    segments.extend([
                        label(format!("{reason} · 重试")),
                        Divider,
                        Keycap("Alt ↵".into()),
                    ]);
                } else {
                    segments.push(label(reason.clone()));
                }
            }
        }
        PopupContent::Segments {
            icon,
            accent,
            segments,
        }
    }
}

impl Part {
    fn layout(&self, cr: &Context, theme: &ThemeConfig, reference: bool) -> pango::Layout {
        if let Self::Preview(text) = self {
            let lay = make_layout(
                cr,
                &theme.font_family,
                theme.font_size,
                pango::Weight::Normal,
                text,
            );
            lay.set_single_paragraph_mode(true);
            lay.set_ellipsize(pango::EllipsizeMode::Start);
            lay.set_width(288 * pango::SCALE);
            return lay;
        }
        let text = match self {
            Self::Timer(_, _) if reference => "−88:88".into(),
            Self::Timer(_, remaining) if *remaining <= 10 => format!("−00:{remaining:02}"),
            Self::Timer(seconds, _) => format!("{:02}:{:02}", seconds / 60, seconds % 60),
            _ => unreachable!(),
        };
        let lay = make_layout(
            cr,
            &theme.font_family,
            theme.badge_font_size,
            pango::Weight::Medium,
            &text,
        );
        let attrs = pango::AttrList::new();
        attrs.insert(pango::AttrFontFeatures::new("tnum"));
        lay.set_attributes(Some(&attrs));
        lay
    }

    pub(super) fn width(&self, cr: &Context, theme: &ThemeConfig) -> f64 {
        match self {
            Self::Meter(_) => WAVE,
            Self::Timer(..) | Self::Preview(_) => {
                self.layout(cr, theme, true).pixel_size().0 as f64
            }
            _ => ICON,
        }
    }

    pub(super) fn draw(&self, cr: &Context, theme: &ThemeConfig, x: f64, cy: f64) -> Result<f64> {
        let width = self.width(cr, theme);
        cr.save()?;
        cr.set_line_cap(LineCap::Round);
        cr.set_line_join(LineJoin::Round);
        cr.set_line_width(1.5);
        match self {
            Self::Meter(levels) => {
                set_rgba(cr, theme.accent_rgba());
                for (i, level) in levels.iter().enumerate() {
                    let h = 3.0 + 2.0 * f64::from((*level).min(7));
                    draw_rounded_rect(cr, x + 4.0 * i as f64, cy - h / 2.0, 2.0, h, 1.0);
                }
                cr.fill()?;
            }
            Self::Spinner(frame) => {
                set_rgba(cr, theme.accent_rgba());
                let angle = f64::from(*frame) * PI / 6.0;
                cr.arc(x + 8.0, cy, 6.0, angle, angle + PI * 1.55);
                cr.stroke()?;
            }
            Self::Destination(local) => draw_destination(cr, theme, x, cy, *local)?,
            Self::Timer(..) | Self::Preview(_) => {
                let layout = self.layout(cr, theme, false);
                let color = match self {
                    Self::Timer(_, 0..=10) => theme.privacy_rgba(),
                    Self::Timer(..) => theme.muted_rgba(),
                    _ => theme.text_rgba(),
                };
                set_rgba(cr, color);
                draw_optically_centered(
                    cr,
                    &layout,
                    x + (width - layout.pixel_size().0 as f64) / 2.0,
                    cy,
                );
            }
        }
        cr.restore()?;
        Ok(width)
    }
}

fn draw_destination(cr: &Context, theme: &ThemeConfig, x: f64, cy: f64, local: bool) -> Result<()> {
    cr.save()?;
    cr.translate(x, cy - 8.0);
    set_rgba(cr, with_alpha(theme.text_rgba(), 0.75));
    cr.set_line_width(1.25);
    if local {
        draw_rounded_rect(cr, 2.5, 3.0, 11.0, 8.0, 1.2);
        cr.move_to(1.0, 13.0);
        cr.line_to(15.0, 13.0);
    } else {
        cr.move_to(5.5, 12.5);
        cr.curve_to(-0.3, 12.5, -0.3, 3.5, 5.5, 3.5);
        cr.curve_to(7.7, 3.5, 9.3, 4.7, 9.9, 6.5);
        cr.curve_to(15.5, 5.3, 16.4, 12.5, 11.6, 12.5);
        cr.close_path();
    }
    cr.stroke()?;
    cr.restore()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_size_is_stable_across_levels_countdown_and_destination() {
        for preset in ["macos-light", "macos-dark"] {
            let theme = ThemeConfig::preset(preset);
            for scale in [120, 160, 240] {
                let render = |level, seconds, local| {
                    let content = PopupContent::Voice(VoiceCapsule::Recording {
                        levels: [level; BARS],
                        preview: String::new(),
                        seconds,
                        remaining: 120 - seconds,
                        local,
                    });
                    let (w, h, pw, ph, bytes) =
                        render_capsule_argb(&theme, &content, scale).unwrap();
                    assert!(bytes.chunks_exact(4).any(|px| px[3] > 200));
                    ((w, h, pw, ph), bytes)
                };
                let (size, initial) = render(0, 12, false);
                for (next, pixels) in [
                    render(7, 12, false),
                    render(0, 115, false),
                    render(0, 12, true),
                ] {
                    assert_eq!(size, next);
                    assert_ne!(initial, pixels);
                }
            }
        }
    }

    #[test]
    fn waiting_animates_and_action_hints_follow_theme() {
        let mut theme = ThemeConfig::preset("macos-light");
        let waiting = |frame| {
            PopupContent::Voice(VoiceCapsule::Waiting {
                frame,
                preview: String::new(),
                local: false,
            })
        };
        let first = render_capsule_argb(&theme, &waiting(0), 160).unwrap();
        let next = render_capsule_argb(&theme, &waiting(1), 160).unwrap();
        assert_eq!((first.0, first.1), (next.0, next.1));
        assert_ne!(first.4, next.4);

        for state in [
            VoiceCapsule::Confirm,
            VoiceCapsule::Retry("识别超时".into()),
        ] {
            let content = PopupContent::Voice(state);
            theme.show_shortcut_hints = true;
            let full = render_capsule_argb(&theme, &content, 160).unwrap();
            theme.show_shortcut_hints = false;
            let compact = render_capsule_argb(&theme, &content, 160).unwrap();
            assert!(full.0 > compact.0);
            assert_eq!(full.1, compact.1);
        }
    }

    #[test]
    fn voice_uses_typing_geometry_and_caps_long_previews() {
        let voice = |preview| {
            PopupContent::Voice(VoiceCapsule::Recording {
                levels: [3; BARS],
                seconds: 4,
                remaining: 116,
                local: false,
                preview,
            })
        };
        let typing = PopupContent::from_hint("已替换 → 语音输入", false);
        for preset in ["macos-light", "macos-dark"] {
            let mut theme = ThemeConfig::preset(preset);
            let content = voice("连续输入 Zeta ".repeat(64));
            let (width, height, _, _, pixels) = render_capsule_argb(&theme, &content, 120).unwrap();
            let (empty, _, _, _, _) =
                render_capsule_argb(&theme, &voice(String::new()), 120).unwrap();
            assert_eq!(height, render_capsule_argb(&theme, &typing, 120).unwrap().1);
            assert!(width > empty && width - empty <= 310);
            theme.border_radius = 0.;
            assert_ne!(
                pixels,
                render_capsule_argb(&theme, &content, 120).unwrap().4
            );
        }
    }
}
