use super::*;

pub const BARS: usize = 21;
const PAD: f64 = 12.0;
const GAP: f64 = 10.0;
const ICON: f64 = 16.0;
const WAVE: f64 = (BARS * 4 - 2) as f64;
const KEY: &str = "Alt ↵";

#[derive(Debug, Clone)]
pub enum VoiceCapsule {
    Recording {
        levels: [u8; BARS],
        seconds: u32,
        remaining: u32,
        local: bool,
    },
    Waiting {
        frame: u8,
        local: bool,
    },
    Retry(String),
    Confirm,
    Error(String),
}

impl VoiceCapsule {
    fn label(&self) -> String {
        match self {
            Self::Recording { remaining, .. } if *remaining <= 10 => {
                format!("−00:{remaining:02}")
            }
            Self::Recording { seconds, .. } => format!("{:02}:{:02}", seconds / 60, seconds % 60),
            Self::Waiting { .. } => "识别中".into(),
            Self::Confirm => "插入".into(),
            Self::Retry(reason) => format!("{reason} · 重试"),
            Self::Error(message) => message.clone(),
        }
    }

    fn layout(&self, cr: &Context, theme: &ThemeConfig, label: &str) -> pango::Layout {
        let pt = (theme.badge_font_size - 1.5).clamp(9.0, 14.0);
        let layout = make_layout(cr, &theme.font_family, pt, pango::Weight::Medium, label);
        if matches!(self, Self::Recording { .. }) {
            let attrs = pango::AttrList::new();
            attrs.insert(pango::AttrFontFeatures::new("tnum"));
            layout.set_attributes(Some(&attrs));
        }
        layout
    }

    fn key_hint(&self, theme: &ThemeConfig) -> bool {
        theme.show_shortcut_hints && matches!(self, Self::Retry(_) | Self::Confirm)
    }

    pub(super) fn measure(&self, cr: &Context, theme: &ThemeConfig) -> (f64, f64) {
        // Reserve the countdown sign too, so the surface never resizes during capture.
        let reference = match self {
            Self::Recording { .. } => "−88:88".into(),
            _ => self.label(),
        };
        let (text_w, text_h) = self.layout(cr, theme, &reference).pixel_size();
        let left = match self {
            Self::Recording { .. } => 7.0 + GAP + WAVE,
            _ => ICON,
        };
        let right = match self {
            Self::Recording { .. } | Self::Waiting { .. } => GAP + DIVIDER_W + GAP + ICON,
            _ if self.key_hint(theme) => GAP + measure_keycap(cr, theme, KEY),
            _ => 0.0,
        };
        (
            (2.0 * PAD + left + GAP + text_w as f64 + right).ceil(),
            (text_h as f64 + 8.0).max(30.0),
        )
    }

    pub(super) fn draw(
        &self,
        cr: &Context,
        theme: &ThemeConfig,
        left: f64,
        width: f64,
        cy: f64,
    ) -> Result<()> {
        let mut x = left + PAD;
        let mut end = left + width - PAD;
        let fg = theme.text_rgba();
        let alert = theme.privacy_rgba();
        cr.save()?;
        cr.set_line_cap(LineCap::Round);
        cr.set_line_join(LineJoin::Round);
        cr.set_line_width(1.5);
        match self {
            Self::Recording { levels, .. } => {
                set_rgba(cr, alert);
                cr.arc(x + 3.5, cy, 3.5, 0.0, 2.0 * PI);
                cr.fill()?;
                x += 7.0 + GAP;
                set_rgba(cr, fg);
                for (i, level) in levels.iter().enumerate() {
                    let h = 3.0 + 2.0 * f64::from((*level).min(7));
                    draw_rounded_rect(cr, x + 4.0 * i as f64, cy - h / 2.0, 2.0, h, 1.0);
                }
                cr.fill()?;
                x += WAVE;
            }
            Self::Waiting { frame, .. } => {
                set_rgba(cr, theme.accent_rgba());
                let angle = f64::from(*frame) * PI / 6.0;
                cr.arc(x + 8.0, cy, 6.0, angle, angle + PI * 1.55);
                cr.stroke()?;
                x += ICON;
            }
            Self::Confirm => {
                set_rgba(cr, theme.accent_rgba());
                cr.move_to(x + 2.5, cy);
                cr.line_to(x + 6.0, cy + 3.5);
                cr.line_to(x + 13.5, cy - 4.0);
                cr.stroke()?;
                x += ICON;
            }
            Self::Retry(_) | Self::Error(_) => {
                set_rgba(cr, alert);
                cr.arc(x + 8.0, cy, 6.5, 0.0, 2.0 * PI);
                cr.move_to(x + 8.0, cy - 3.0);
                cr.line_to(x + 8.0, cy + 0.5);
                cr.stroke()?;
                cr.arc(x + 8.0, cy + 3.0, 0.85, 0.0, 2.0 * PI);
                cr.fill()?;
                x += ICON;
            }
        }
        x += GAP;
        match self {
            Self::Recording { local, .. } | Self::Waiting { local, .. } => {
                end -= ICON;
                draw_destination(cr, theme, end, cy, *local)?;
                end -= GAP + DIVIDER_W;
                set_rgba(cr, theme.border_rgba());
                cr.rectangle(end, cy - 7.0, DIVIDER_W, 14.0);
                cr.fill()?;
                end -= GAP;
            }
            _ if self.key_hint(theme) => {
                end -= measure_keycap(cr, theme, KEY);
                draw_keycap(cr, theme, end, cy, KEY);
                end -= GAP;
            }
            _ => {}
        }
        let label = self.layout(cr, theme, &self.label());
        let (w, h) = label.pixel_size();
        let countdown = matches!(
            self,
            Self::Recording {
                remaining: 0..=10,
                ..
            }
        );
        set_rgba(cr, if countdown { alert } else { fg });
        cr.move_to(x + (end - x - w as f64) / 2.0, cy - h as f64 / 2.0 - 0.5);
        pangocairo::functions::show_layout(cr, &label);
        cr.restore()?;
        Ok(())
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
}
