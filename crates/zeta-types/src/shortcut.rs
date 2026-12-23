use crate::{KeyEvent, KeyModifiers, keysym};
use anyhow::Result;
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyCombo {
    pub keyval: u32,
    pub modifiers: KeyModifiers,
}

impl KeyCombo {
    /// A menu-only action. Existing user shortcuts and voice always win.
    pub const COLLECT_SHORTCUT: &'static str = "Ctrl+Shift+S";

    pub fn collect_shortcut() -> &'static Self {
        static SHORTCUT: std::sync::LazyLock<KeyCombo> =
            std::sync::LazyLock::new(|| KeyCombo::parse(KeyCombo::COLLECT_SHORTCUT).unwrap());
        &SHORTCUT
    }

    /// Parses strings like `"Alt+Backspace"`, `"Ctrl+Shift+U"`, `"Tab"`, `"Return"`.
    pub fn parse(spec: &str) -> Result<Self> {
        let mut modifiers = KeyModifiers::default();
        let mut key_token: Option<&str> = None;

        for part in spec.split('+').map(str::trim).filter(|p| !p.is_empty()) {
            match part.to_ascii_lowercase().as_str() {
                "alt" | "mod1" => modifiers.alt = true,
                "ctrl" | "control" => modifiers.ctrl = true,
                "shift" => modifiers.shift = true,
                "super" | "meta" | "win" => modifiers.super_key = true,
                _ => key_token = Some(part),
            }
        }

        let token = key_token.ok_or_else(|| anyhow::anyhow!("missing key in shortcut: {spec}"))?;
        let keyval = match token.to_ascii_lowercase().as_str() {
            "backspace" => keysym::BACKSPACE,
            "tab" => keysym::TAB,
            "return" | "enter" => keysym::RETURN,
            "escape" | "esc" => keysym::ESCAPE,
            "space" => keysym::SPACE,
            "delete" | "del" => keysym::DELETE,
            "period" | "dot" => '.' as u32,
            "comma" => ',' as u32,
            s if s.len() == 1 => s.chars().next().unwrap() as u32,
            other => anyhow::bail!("unsupported key name in shortcut: {other}"),
        };

        Ok(Self { keyval, modifiers })
    }

    pub fn matches(&self, ev: &KeyEvent) -> bool {
        self.matches_logical(crate::input::LogicalKey::from_v1(ev.keyval), ev.modifiers)
    }

    pub fn matches_logical(&self, key: crate::input::LogicalKey, modifiers: KeyModifiers) -> bool {
        use crate::input::LogicalKey;
        let normalized = |key| match key {
            LogicalKey::Character(c) => LogicalKey::Character(c.to_ascii_lowercase()),
            LogicalKey::KeypadEnter => LogicalKey::Enter,
            other => other,
        };
        modifiers == self.modifiers
            && normalized(key) == normalized(LogicalKey::from_v1(self.keyval))
    }
}
