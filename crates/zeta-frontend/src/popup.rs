use zeta_types::Candidate;
pub mod voice;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccentKind {
    Normal,
    Semantic,
    Privacy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadgeIcon {
    Stream,
    Semantic,
    Check,
    Candidates,
    Privacy,
}

#[derive(Debug, Clone)]
pub enum CapsuleSegment {
    Voice(voice::Part),
    /// Concentric accent-colored pill chip (matches selected candidate #1 in `PreeditPopup`).
    Pill {
        text: String,
        accent: AccentKind,
    },
    Text {
        text: String,
        muted: bool,
        bold: bool,
        strike: bool,
        accent: Option<AccentKind>,
    },
    /// Crisp custom Cairo vector arrow (never renders raw `->` or `→` font glyphs).
    Arrow {
        accent: AccentKind,
    },
    /// Uniform macOS-style mini keyboard keycap chip (`Tab`, `Alt ↵`, `Alt ⌫`).
    Keycap(String),
    /// Delicate vertical hairline divider.
    Divider,
}

#[derive(Debug, Clone)]
pub enum PopupContent {
    Hidden,
    Voice(voice::VoiceCapsule),
    Segments {
        icon: Option<BadgeIcon>,
        accent: AccentKind,
        segments: Vec<CapsuleSegment>,
    },
    Candidates {
        composition: Option<String>,
        candidates: Vec<Candidate>,
        selected_index: usize,
        page_label: Option<String>,
        show_page_keys: bool,
        /// Render as a 3×3 nine-grid (`九宫格`) for the post-replace `Tab` picker.
        grid: bool,
    },
}

impl PopupContent {
    /// Use the same measured heading in both row and grid layouts. Changing
    /// this line never changes the candidates or the application preedit.
    pub fn set_heading(&mut self, heading: Option<String>) {
        if let Self::Candidates { composition, .. } = self {
            *composition = heading;
        }
    }

    /// Parses engine/daemon hint strings into structured, label-free visual segments
    /// (SF-style vector icon + crisp vector arrow + uniform keycap chips).
    pub fn from_hint(raw: &str, is_semantic_suggestion: bool) -> Self {
        let trimmed = raw.trim();

        // 1. Semantic suggestion: "语义建议: 无赶方案 → 无感方案 (Alt+Return 采纳)"
        if let Some(rest) = trimmed
            .strip_prefix("语义建议:")
            .or_else(|| trimmed.strip_prefix("语义建议："))
        {
            let (pair_part, shortcut_raw) = split_trailing_parens(rest.trim());
            let mut segments = Vec::new();
            if let Some((old_w, new_w)) = split_arrow_pair(pair_part) {
                segments.push(CapsuleSegment::Text {
                    text: old_w.to_string(),
                    muted: true,
                    bold: false,
                    strike: true,
                    accent: None,
                });
                segments.push(CapsuleSegment::Arrow {
                    accent: AccentKind::Semantic,
                });
                segments.push(CapsuleSegment::Text {
                    text: new_w.to_string(),
                    muted: false,
                    bold: true,
                    strike: false,
                    accent: Some(AccentKind::Semantic),
                });
            } else {
                segments.push(CapsuleSegment::Text {
                    text: pair_part.to_string(),
                    muted: false,
                    bold: true,
                    strike: false,
                    accent: None,
                });
            }
            let key_label = format_keycap_label(shortcut_raw.unwrap_or("Alt+Return"));
            segments.push(CapsuleSegment::Divider);
            segments.push(CapsuleSegment::Keycap(key_label));
            return Self::Segments {
                icon: Some(BadgeIcon::Semantic),
                accent: AccentKind::Semantic,
                segments,
            };
        }

        // 2. Semantic accepted: "已修正: 无赶方案 → 无感方案 (Alt+BS撤回)"
        if let Some(rest) = trimmed
            .strip_prefix("已修正:")
            .or_else(|| trimmed.strip_prefix("已修正："))
        {
            let (pair_part, _) = split_trailing_parens(rest.trim());
            let mut segments = Vec::new();
            if let Some((old_w, new_w)) = split_arrow_pair(pair_part) {
                segments.push(CapsuleSegment::Text {
                    text: old_w.to_string(),
                    muted: true,
                    bold: false,
                    strike: true,
                    accent: None,
                });
                segments.push(CapsuleSegment::Arrow {
                    accent: AccentKind::Semantic,
                });
                segments.push(CapsuleSegment::Text {
                    text: new_w.to_string(),
                    muted: false,
                    bold: true,
                    strike: false,
                    accent: None,
                });
            } else {
                segments.push(CapsuleSegment::Text {
                    text: pair_part.to_string(),
                    muted: false,
                    bold: true,
                    strike: false,
                    accent: None,
                });
            }
            segments.push(CapsuleSegment::Divider);
            segments.push(CapsuleSegment::Keycap("Alt ⌫".into()));
            return Self::Segments {
                icon: Some(BadgeIcon::Check),
                accent: AccentKind::Semantic,
                segments,
            };
        }

        // 3. Semantic undo / privacy bypass
        if let Some(rest) = trimmed
            .strip_prefix("已撤回:")
            .or_else(|| trimmed.strip_prefix("已撤回："))
        {
            return Self::Segments {
                icon: Some(BadgeIcon::Check),
                accent: AccentKind::Normal,
                segments: vec![CapsuleSegment::Text {
                    text: rest.trim().to_string(),
                    muted: false,
                    bold: true,
                    strike: false,
                    accent: None,
                }],
            };
        }
        if trimmed.contains("隐私") || trimmed.contains("密码") {
            return Self::Segments {
                icon: Some(BadgeIcon::Privacy),
                accent: AccentKind::Privacy,
                segments: vec![CapsuleSegment::Text {
                    text: trimmed.to_string(),
                    muted: false,
                    bold: true,
                    strike: false,
                    accent: Some(AccentKind::Privacy),
                }],
            };
        }

        // 4. Stream post-replace hint:
        //    - Engine format: "{chosen} (Tab→{next} · Alt+BS撤回)"
        //    - Legacy format: "已替换 → 严重 · Tab 换词(严肃) · Alt+BS 撤销"
        //    - Undo-flip format: "已切换 → hello"
        let body = trimmed
            .strip_prefix("已替换 → ")
            .or_else(|| trimmed.strip_prefix("已替换 -> "))
            .or_else(|| trimmed.strip_prefix("已切换 → "))
            .or_else(|| trimmed.strip_prefix("已切换 -> "))
            .unwrap_or(trimmed);

        let (chosen_str, trailing_parts): (&str, Vec<&str>) =
            if let (main, Some(inner)) = split_trailing_parens(body) {
                if inner.contains("Tab") || inner.contains("Alt+BS") || inner.contains("撤") {
                    (main, inner.split(" · ").map(str::trim).collect())
                } else {
                    let parts: Vec<&str> = body.split(" · ").map(str::trim).collect();
                    let first = parts.first().copied().unwrap_or("");
                    (first, parts.into_iter().skip(1).collect())
                }
            } else {
                let parts: Vec<&str> = body.split(" · ").map(str::trim).collect();
                let first = parts.first().copied().unwrap_or("");
                (first, parts.into_iter().skip(1).collect())
            };

        let mut segments = Vec::new();
        if !chosen_str.is_empty() {
            segments.push(if is_semantic_suggestion {
                CapsuleSegment::Text {
                    text: chosen_str.to_string(),
                    muted: false,
                    bold: true,
                    strike: false,
                    accent: None,
                }
            } else {
                CapsuleSegment::Pill {
                    text: chosen_str.to_string(),
                    accent: AccentKind::Normal,
                }
            });
        }

        let mut alt_cand: Option<String> = None;
        let mut has_tab = false;
        let mut has_undo = false;
        for part in trailing_parts {
            if let Some(after_tab) = part
                .strip_prefix("Tab→")
                .or_else(|| part.strip_prefix("Tab->"))
            {
                has_tab = true;
                let cand = after_tab.trim();
                if !cand.is_empty() {
                    alt_cand = Some(cand.to_string());
                }
            } else if part.contains("Tab") {
                has_tab = true;
                if let Some(start) = part.find('(')
                    && let Some(end) = part.rfind(')')
                    && end > start + 1
                {
                    alt_cand = Some(part[start + 1..end].trim().to_string());
                }
            } else if part.contains("Alt+BS") || part.contains("撤销") || part.contains("撤回")
            {
                has_undo = true;
            }
        }

        if has_tab || has_undo {
            segments.push(CapsuleSegment::Divider);
            if has_tab {
                segments.push(CapsuleSegment::Keycap("Tab".into()));
            }
            if let Some(next_word) = alt_cand {
                segments.push(CapsuleSegment::Text {
                    text: next_word,
                    muted: true,
                    bold: false,
                    strike: false,
                    accent: None,
                });
            }
            if has_undo {
                segments.push(CapsuleSegment::Keycap("Alt ⌫".into()));
            }
        }

        Self::Segments {
            icon: if is_semantic_suggestion {
                Some(BadgeIcon::Semantic)
            } else {
                None
            },
            accent: if is_semantic_suggestion {
                AccentKind::Semantic
            } else {
                AccentKind::Normal
            },
            segments,
        }
    }
}

fn split_trailing_parens(s: &str) -> (&str, Option<&str>) {
    let trimmed = s.trim();
    if !trimmed.ends_with(')') {
        return (trimmed, None);
    }
    let mut depth = 0usize;
    let mut open_idx = None;
    for (idx, ch) in trimmed.char_indices().rev() {
        match ch {
            ')' => depth += 1,
            '(' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    open_idx = Some(idx);
                    break;
                }
            }
            _ => {}
        }
    }
    if let Some(open) = open_idx
        && open < trimmed.len() - 1
    {
        let main = trimmed[..open].trim();
        let inner = trimmed[open + 1..trimmed.len() - 1].trim();
        return (main, Some(inner));
    }
    (trimmed, None)
}

fn split_arrow_pair(s: &str) -> Option<(&str, &str)> {
    s.split_once('→')
        .or_else(|| s.split_once("->"))
        .map(|(a, b)| (a.trim(), b.trim()))
        .filter(|(a, b)| !a.is_empty() && !b.is_empty())
}

fn format_keycap_label(raw: &str) -> String {
    let token = raw.split_whitespace().next().unwrap_or(raw);
    token
        .replace("Alt+Return", "Alt ↵")
        .replace("Alt+Enter", "Alt ↵")
        .replace("Alt+Backspace", "Alt ⌫")
        .replace("Alt+BS", "Alt ⌫")
        .replace('+', " ")
}

pub fn extract_page_info(hint: Option<&str>) -> (Option<String>, bool) {
    let Some(h) = hint else {
        return (None, false);
    };
    if let (Some(start), Some(end)) = (h.find('第'), h.find('页'))
        && end > start
    {
        let page_num = &h[start + '第'.len_utf8()..end];
        let multi_page = !page_num.ends_with("/1");
        return (Some(page_num.to_string()), multi_page);
    }
    (None, false)
}
