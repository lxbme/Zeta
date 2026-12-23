use super::*;

pub const BARS: usize = 21;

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
    pub fn segments(&self) -> PopupContent {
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
