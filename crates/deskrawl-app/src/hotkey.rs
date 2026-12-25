//! 老板键的组合键字符串（`docs/m9-spec.md` 第 2 节）：格式如 `Ctrl+Alt+D`。
//!
//! 规范写法按 `Ctrl`、`Alt`、`Shift`、`Win` 的顺序列出修饰键，最后是一个主键。解析时不区分大小写，
//! 接受 `Control` 作为 `Ctrl` 的别名。必须至少有一个修饰键；只用 `Shift` 修饰字母、数字或空格会
//! 占用正常输入（例如大写字母），同样拒绝。

use std::fmt;

/// 一个组合键。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hotkey {
    /// Ctrl。
    pub ctrl: bool,
    /// Alt。
    pub alt: bool,
    /// Shift。
    pub shift: bool,
    /// Windows 徽标键。
    pub win: bool,
    /// 主键。
    pub key: Key,
}

/// 支持的主键：字母、数字、F1–F24、空格与编辑/方向键。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// `A`–`Z`。
    Letter(u8),
    /// `0`–`9`。
    Digit(u8),
    /// `F1`–`F24`。
    Function(u8),
    /// 其他命名键。
    Named(NamedKey),
}

/// 命名键。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamedKey {
    /// 空格。
    Space,
    /// Insert。
    Insert,
    /// Delete。
    Delete,
    /// Home。
    Home,
    /// End。
    End,
    /// PageUp。
    PageUp,
    /// PageDown。
    PageDown,
    /// ←。
    Left,
    /// ↑。
    Up,
    /// →。
    Right,
    /// ↓。
    Down,
}

const NAMED: [(NamedKey, &str, u16); 11] = [
    (NamedKey::Space, "Space", 0x20),
    (NamedKey::PageUp, "PageUp", 0x21),
    (NamedKey::PageDown, "PageDown", 0x22),
    (NamedKey::End, "End", 0x23),
    (NamedKey::Home, "Home", 0x24),
    (NamedKey::Left, "Left", 0x25),
    (NamedKey::Up, "Up", 0x26),
    (NamedKey::Right, "Right", 0x27),
    (NamedKey::Down, "Down", 0x28),
    (NamedKey::Insert, "Insert", 0x2D),
    (NamedKey::Delete, "Delete", 0x2E),
];

/// Esc 的虚拟键码：捕获时按 Esc（不带修饰键）表示取消。
pub const VK_ESCAPE: u16 = 0x1B;

impl Key {
    /// 规范名称。
    pub fn name(self) -> String {
        match self {
            Self::Letter(c) | Self::Digit(c) => char::from(c).to_string(),
            Self::Function(n) => format!("F{n}"),
            Self::Named(named) => NAMED
                .iter()
                .find(|(k, _, _)| *k == named)
                .map_or_else(String::new, |(_, name, _)| (*name).to_owned()),
        }
    }

    /// 按名称（不区分大小写）查找。
    pub fn parse(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        if bytes.len() == 1 {
            let c = bytes[0].to_ascii_uppercase();
            return match c {
                b'A'..=b'Z' => Some(Self::Letter(c)),
                b'0'..=b'9' => Some(Self::Digit(c)),
                _ => None,
            };
        }
        if let Some(number) = text
            .strip_prefix('F')
            .or_else(|| text.strip_prefix('f'))
            .filter(|n| !n.starts_with('0'))
            .and_then(|n| n.parse::<u8>().ok())
            .filter(|n| (1..=24).contains(n))
        {
            return Some(Self::Function(number));
        }
        NAMED
            .iter()
            .find(|(_, name, _)| name.eq_ignore_ascii_case(text))
            .map(|(key, _, _)| Self::Named(*key))
    }

    /// Windows 虚拟键码。
    pub fn virtual_key(self) -> u16 {
        match self {
            Self::Letter(c) | Self::Digit(c) => u16::from(c),
            Self::Function(n) => 0x70 + u16::from(n) - 1,
            Self::Named(named) => NAMED
                .iter()
                .find(|(k, _, _)| *k == named)
                .map_or(0, |(_, _, vk)| *vk),
        }
    }

    /// 由虚拟键码查找；不支持的键返回 `None`。
    pub fn from_virtual_key(vk: u16) -> Option<Self> {
        match vk {
            0x41..=0x5A | 0x30..=0x39 => u8::try_from(vk).ok().map(|c| {
                if c.is_ascii_digit() {
                    Self::Digit(c)
                } else {
                    Self::Letter(c)
                }
            }),
            0x70..=0x87 => u8::try_from(vk - 0x70 + 1).ok().map(Self::Function),
            _ => NAMED
                .iter()
                .find(|(_, _, code)| *code == vk)
                .map(|(key, _, _)| Self::Named(*key)),
        }
    }

    fn is_typing_key(self) -> bool {
        matches!(
            self,
            Self::Letter(_) | Self::Digit(_) | Self::Named(NamedKey::Space)
        )
    }
}

impl Hotkey {
    /// 解析并校验组合键字符串。
    pub fn parse(text: &str) -> Result<Self, String> {
        let parts: Vec<&str> = text.split('+').map(str::trim).collect();
        let Some((key_text, modifiers)) = parts.split_last() else {
            return Err("组合键为空".to_owned());
        };
        let mut hotkey = Self {
            ctrl: false,
            alt: false,
            shift: false,
            win: false,
            key: Key::parse(key_text).ok_or_else(|| {
                format!("{key_text:?} 不是支持的主键（字母、数字、F1–F24、Space、方向键等）")
            })?,
        };
        for modifier in modifiers {
            let slot = match modifier.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => &mut hotkey.ctrl,
                "alt" => &mut hotkey.alt,
                "shift" => &mut hotkey.shift,
                "win" => &mut hotkey.win,
                _ => return Err(format!("{modifier:?} 不是修饰键（Ctrl、Alt、Shift、Win）")),
            };
            if *slot {
                return Err(format!("修饰键 {modifier} 重复"));
            }
            *slot = true;
        }
        hotkey.validate()?;
        Ok(hotkey)
    }

    /// 校验修饰键要求。
    pub fn validate(&self) -> Result<(), String> {
        if !(self.ctrl || self.alt || self.shift || self.win) {
            return Err("组合键必须至少包含一个修饰键（Ctrl、Alt、Shift 或 Win）".to_owned());
        }
        if !(self.ctrl || self.alt || self.win) && self.key.is_typing_key() {
            return Err(
                "只用 Shift 修饰字母、数字或空格会影响正常输入，请再加 Ctrl、Alt 或 Win".to_owned(),
            );
        }
        Ok(())
    }
}

impl fmt::Display for Hotkey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (on, name) in [
            (self.ctrl, "Ctrl"),
            (self.alt, "Alt"),
            (self.shift, "Shift"),
            (self.win, "Win"),
        ] {
            if on {
                write!(f, "{name}+")?;
            }
        }
        f.write_str(&self.key.name())
    }
}

/// 一次组合键捕获的结果（`POST /api/v1/window/hotkey-capture`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeyCapture {
    /// 捕获到合法的组合键。
    Pressed(Hotkey),
    /// 用户按了 Esc。
    Cancelled,
    /// 超时没有按键。
    TimedOut,
    /// 按下的组合不合格（单键、不支持的键等），附中文原因。
    Rejected(String),
    /// 已有一次捕获在进行。
    Busy,
    /// `--no-window` 模式。
    NoWindow,
}

/// 把捕获到的按键（虚拟键码与修饰键状态）整理为结果。
pub fn capture_result(vk: u16, ctrl: bool, alt: bool, shift: bool, win: bool) -> HotkeyCapture {
    if vk == VK_ESCAPE && !(ctrl || alt || shift || win) {
        return HotkeyCapture::Cancelled;
    }
    let Some(key) = Key::from_virtual_key(vk) else {
        return HotkeyCapture::Rejected(format!(
            "不支持虚拟键码 0x{vk:02X}；请使用字母、数字、F1–F24、Space、方向键等"
        ));
    };
    let hotkey = Hotkey {
        ctrl,
        alt,
        shift,
        win,
        key,
    };
    match hotkey.validate() {
        Ok(()) => HotkeyCapture::Pressed(hotkey),
        Err(reason) => {
            HotkeyCapture::Rejected(format!("{reason}（按下的是 {}）", hotkey.key.name()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_formats_canonically() {
        let key = Hotkey::parse("ctrl + alt + d").unwrap();
        assert_eq!(key.to_string(), "Ctrl+Alt+D");
        assert_eq!(
            Hotkey::parse("Shift+Control+f12").unwrap().to_string(),
            "Ctrl+Shift+F12"
        );
        assert_eq!(
            Hotkey::parse("Win+Shift+PageDown").unwrap().to_string(),
            "Shift+Win+PageDown"
        );
        assert_eq!(Hotkey::parse("Alt+0").unwrap().key, Key::Digit(b'0'));
        assert_eq!(Hotkey::parse("Shift+F5").unwrap().to_string(), "Shift+F5");
        for text in ["Ctrl+Alt+D", "Alt+Space", "Ctrl+F24", "Win+Up"] {
            assert_eq!(Hotkey::parse(text).unwrap().to_string(), text);
        }
    }

    #[test]
    fn rejects_invalid_combinations() {
        for bad in [
            "",
            "D",
            "F5",
            "Ctrl",
            "Ctrl+",
            "Ctrl+Alt",
            "Ctrl+Ctrl+D",
            "Ctrl+Meta+D",
            "Ctrl+Esc",
            "Ctrl+F0",
            "Ctrl+F25",
            "Ctrl+F01",
            "Ctrl+DD",
            "Shift+A",
            "Shift+1",
            "Shift+Space",
            "Ctrl+Alt+D+E",
        ] {
            assert!(Hotkey::parse(bad).is_err(), "{bad:?}");
        }
        assert!(Hotkey::parse("D").unwrap_err().contains("修饰键"));
    }

    #[test]
    fn virtual_keys_round_trip() {
        for text in [
            "A", "Z", "0", "9", "F1", "F24", "Space", "Insert", "Delete", "Home", "End", "PageUp",
            "PageDown", "Left", "Up", "Right", "Down",
        ] {
            let key = Key::parse(text).unwrap();
            assert_eq!(
                Key::from_virtual_key(key.virtual_key()),
                Some(key),
                "{text}"
            );
            assert_eq!(key.name(), text);
        }
        assert_eq!(Key::parse("d").unwrap().virtual_key(), 0x44);
        assert_eq!(Key::parse("F1").unwrap().virtual_key(), 0x70);
        assert_eq!(Key::from_virtual_key(0x1B), None);
        assert_eq!(Key::from_virtual_key(0x10), None, "Shift 本身不是主键");
    }

    #[test]
    fn capture_results() {
        assert_eq!(
            capture_result(0x44, true, true, false, false),
            HotkeyCapture::Pressed(Hotkey::parse("Ctrl+Alt+D").unwrap())
        );
        assert_eq!(
            capture_result(VK_ESCAPE, false, false, false, false),
            HotkeyCapture::Cancelled
        );
        match capture_result(0x44, false, false, false, false) {
            HotkeyCapture::Rejected(reason) => {
                assert!(reason.contains("修饰键") && reason.contains("D"))
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            capture_result(0x5D, true, false, false, false),
            HotkeyCapture::Rejected(_)
        ));
        assert!(matches!(
            capture_result(VK_ESCAPE, true, false, false, false),
            HotkeyCapture::Rejected(_)
        ));
    }
}
