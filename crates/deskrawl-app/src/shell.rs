//! 托盘图标、老板键与组合键捕获（`docs/m9-spec.md` 第 2 节）。
//!
//! 只在窗口模式下使用。托盘与热键管理器都在事件循环线程上创建：它们的隐藏窗口收到的消息由
//! tao 的消息循环派发，事件经 [`EventLoopProxy`] 转回事件循环处理。

use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use deskrawl_app::hotkey::{Hotkey, HotkeyCapture, Key, NamedKey, capture_result};
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use tao::event_loop::EventLoopProxy;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::icon;
use crate::sys;
use crate::window::{TITLE, UserEvent};

/// 托盘菜单与托盘图标触发的动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    /// 显示或隐藏窗口（菜单项或左键单击图标）。
    Toggle,
    /// 连接游戏。
    Connect,
    /// 断开连接。
    Disconnect,
    /// 刷新快照。
    Refresh,
    /// 退出程序。
    Quit,
}

const MENU: [(&str, &str, TrayAction); 5] = [
    ("toggle", "显示/隐藏窗口", TrayAction::Toggle),
    ("connect", "连接游戏", TrayAction::Connect),
    ("disconnect", "断开", TrayAction::Disconnect),
    ("refresh", "刷新快照", TrayAction::Refresh),
    ("quit", "退出", TrayAction::Quit),
];

fn action_for(id: &str) -> Option<TrayAction> {
    MENU.iter()
        .find(|(menu_id, _, _)| *menu_id == id)
        .map(|(_, _, action)| *action)
}

/// 事件处理函数在其他线程调用，代理用互斥量包装以满足 `Sync`。
type SharedProxy = Arc<Mutex<EventLoopProxy<UserEvent>>>;

fn send(proxy: &SharedProxy, event: UserEvent) {
    let proxy = proxy.lock().unwrap_or_else(PoisonError::into_inner);
    let _ = proxy.send_event(event);
}

/// 托盘句柄及只读摘要菜单项（M10c，每 2 秒仅从内存缓存刷新，不发网络请求）。
pub struct TrayHandle {
    _tray: TrayIcon,
    game_summary: MenuItem,
    managed_summary: MenuItem,
}

impl TrayHandle {
    /// 更新只读禁用态的状态摘要文本。
    pub fn update_summary(&self, game_line: &str, managed_line: &str) {
        self.game_summary.set_text(game_line);
        self.managed_summary.set_text(managed_line);
    }
}

/// 创建托盘图标与菜单，并把菜单与单击事件转发到事件循环。
pub fn create_tray(proxy: EventLoopProxy<UserEvent>) -> Result<TrayHandle, String> {
    let menu = Menu::new();
    let game_summary = MenuItem::with_id("summary_game", "游戏：未连接", false, None);
    let managed_summary = MenuItem::with_id("summary_managed", "托管：空闲", false, None);
    menu.append(&game_summary)
        .map_err(|e| format!("无法创建托盘菜单：{e}"))?;
    menu.append(&managed_summary)
        .map_err(|e| format!("无法创建托盘菜单：{e}"))?;
    menu.append(&PredefinedMenuItem::separator())
        .map_err(|e| format!("无法创建托盘菜单：{e}"))?;
    for (index, (id, text, _)) in MENU.iter().enumerate() {
        if index == MENU.len() - 1 {
            menu.append(&PredefinedMenuItem::separator())
                .map_err(|e| format!("无法创建托盘菜单：{e}"))?;
        }
        menu.append(&MenuItem::with_id(*id, *text, true, None))
            .map_err(|e| format!("无法创建托盘菜单：{e}"))?;
    }
    let icon = Icon::from_rgba(icon::rgba(), icon::SIZE, icon::SIZE)
        .map_err(|e| format!("无法创建托盘图标：{e}"))?;
    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_tooltip(TITLE)
        .with_icon(icon)
        .build()
        .map_err(|e| format!("无法创建托盘图标：{e}"))?;

    let shared: SharedProxy = Arc::new(Mutex::new(proxy));
    let menu_proxy = Arc::clone(&shared);
    MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
        if let Some(action) = action_for(&event.id.0) {
            send(&menu_proxy, UserEvent::Tray(action));
        }
    })));
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = event
        {
            send(&shared, UserEvent::Tray(TrayAction::Toggle));
        }
    }));
    Ok(TrayHandle {
        _tray: tray,
        game_summary,
        managed_summary,
    })
}

/// 把 [`Hotkey`] 转为 `global-hotkey` 的表示。
fn to_global(hotkey: &Hotkey) -> Result<HotKey, String> {
    let mut mods = Modifiers::empty();
    for (on, flag) in [
        (hotkey.ctrl, Modifiers::CONTROL),
        (hotkey.alt, Modifiers::ALT),
        (hotkey.shift, Modifiers::SHIFT),
        (hotkey.win, Modifiers::META),
    ] {
        if on {
            mods |= flag;
        }
    }
    let name = match hotkey.key {
        Key::Letter(c) => format!("Key{}", char::from(c)),
        Key::Digit(c) => format!("Digit{}", char::from(c)),
        Key::Named(NamedKey::Left) => "ArrowLeft".to_owned(),
        Key::Named(NamedKey::Up) => "ArrowUp".to_owned(),
        Key::Named(NamedKey::Right) => "ArrowRight".to_owned(),
        Key::Named(NamedKey::Down) => "ArrowDown".to_owned(),
        other => other.name(),
    };
    let code = Code::from_str(&name).map_err(|_| format!("不支持的主键 {name}"))?;
    Ok(HotKey::new(Some(mods), code))
}

/// 老板键的注册状态。
pub struct Hotkeys {
    manager: Result<GlobalHotKeyManager, String>,
    wanted: Option<Hotkey>,
    registered: Option<HotKey>,
    error: Option<String>,
}

impl Hotkeys {
    /// 创建热键管理器，并把按下事件转发到事件循环。管理器创建失败时记录原因，不影响启动。
    pub fn new(proxy: EventLoopProxy<UserEvent>) -> Self {
        let manager =
            GlobalHotKeyManager::new().map_err(|e| format!("无法创建全局热键管理器：{e}"));
        if manager.is_ok() {
            let shared: SharedProxy = Arc::new(Mutex::new(proxy));
            GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
                if event.state() == HotKeyState::Pressed {
                    send(&shared, UserEvent::Hotkey(event.id()));
                }
            }));
        }
        Self {
            manager,
            wanted: None,
            registered: None,
            error: None,
        }
    }

    /// 按设置注册老板键；与已注册的相同时什么也不做。失败（例如被其他程序占用）时记录中文原因，
    /// 下次设置变化时重试。
    pub fn apply(&mut self, wanted: Option<Hotkey>) {
        if wanted == self.wanted && self.registered.is_some() {
            return;
        }
        self.wanted = wanted;
        self.error = None;
        let manager = match &self.manager {
            Ok(manager) => manager,
            Err(reason) => {
                self.error = wanted.map(|_| reason.clone());
                return;
            }
        };
        if let Some(old) = self.registered.take() {
            let _ = manager.unregister(old);
        }
        let Some(hotkey) = wanted else {
            return;
        };
        let result = to_global(&hotkey).and_then(|global| {
            manager
                .register(global)
                .map(|()| global)
                .map_err(|e| match e {
                    global_hotkey::Error::AlreadyRegistered(_) => {
                        format!("组合键 {hotkey} 已被其他程序占用，请换一个")
                    }
                    other => format!("无法注册组合键 {hotkey}：{other}"),
                })
        });
        match result {
            Ok(global) => self.registered = Some(global),
            Err(reason) => self.error = Some(reason),
        }
    }

    /// 事件中的热键 ID 是否为当前老板键。
    pub fn is_toggle(&self, id: u32) -> bool {
        self.registered.is_some_and(|hotkey| hotkey.id() == id)
    }

    /// 设置中的老板键（规范写法）。
    pub fn binding(&self) -> Option<String> {
        self.wanted.map(|hotkey| hotkey.to_string())
    }

    /// 是否已注册。
    pub fn registered(&self) -> bool {
        self.registered.is_some()
    }

    /// 注册失败的原因。
    pub fn error(&self) -> Option<String> {
        self.error.clone()
    }

    /// 注销老板键（退出前调用）。
    pub fn clear(&mut self) {
        if let (Ok(manager), Some(old)) = (&self.manager, self.registered.take()) {
            let _ = manager.unregister(old);
        }
    }
}

/// 捕获时轮询按键状态的间隔。
const CAPTURE_POLL: Duration = Duration::from_millis(15);
/// 不作为主键的虚拟键：Shift/Ctrl/Alt（含左右）、Win、IME 处理键与 Unicode 包。
const IGNORED_KEYS: [u16; 12] = [
    0x10, 0x11, 0x12, 0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0x5B, 0x5C, 0xE5,
];
const VK_PACKET: u16 = 0xE7;

fn candidate_keys() -> impl Iterator<Item = u16> {
    (0x08..=0xFEu16).filter(|vk| !IGNORED_KEYS.contains(vk) && *vk != VK_PACKET)
}

/// 组合键捕获：同一时间只允许一次；进行中时事件循环忽略老板键。
#[derive(Debug, Default)]
pub struct Capture {
    active: AtomicBool,
}

impl Capture {
    /// 是否正在捕获。
    pub fn active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }

    /// 轮询全局按键状态，返回第一个新按下的非修饰键及当时的修饰键（阻塞，最多 `timeout`）。
    /// 开始时已按住的键要先松开才算新按下。
    pub fn run(&self, timeout: Duration) -> HotkeyCapture {
        if self.active.swap(true, Ordering::SeqCst) {
            return HotkeyCapture::Busy;
        }
        let result = poll(timeout);
        self.active.store(false, Ordering::SeqCst);
        result
    }
}

fn poll(timeout: Duration) -> HotkeyCapture {
    let deadline = Instant::now() + timeout;
    let mut held = [false; 256];
    for vk in candidate_keys() {
        held[usize::from(vk)] = sys::key_down(vk);
    }
    while Instant::now() < deadline {
        thread::sleep(CAPTURE_POLL);
        for vk in candidate_keys() {
            let down = sys::key_down(vk);
            let slot = &mut held[usize::from(vk)];
            if down && !*slot {
                return capture_result(
                    vk,
                    sys::key_down(0x11),
                    sys::key_down(0x12),
                    sys::key_down(0x10),
                    sys::key_down(0x5B) || sys::key_down(0x5C),
                );
            }
            *slot = down;
        }
    }
    HotkeyCapture::TimedOut
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_ids_map_to_actions() {
        assert_eq!(action_for("toggle"), Some(TrayAction::Toggle));
        assert_eq!(action_for("quit"), Some(TrayAction::Quit));
        assert_eq!(action_for("other"), None);
        assert_eq!(
            MENU.map(|(_, text, _)| text),
            ["显示/隐藏窗口", "连接游戏", "断开", "刷新快照", "退出"]
        );
    }

    #[test]
    fn every_supported_key_converts() {
        let mut names: Vec<String> = Vec::new();
        names.extend((b'A'..=b'Z').map(|c| char::from(c).to_string()));
        names.extend((b'0'..=b'9').map(|c| char::from(c).to_string()));
        names.extend((1..=24).map(|n| format!("F{n}")));
        for named in [
            "Space", "Insert", "Delete", "Home", "End", "PageUp", "PageDown", "Left", "Up",
            "Right", "Down",
        ] {
            names.push(named.to_owned());
        }
        for name in names {
            let hotkey = Hotkey::parse(&format!("Ctrl+Alt+{name}")).unwrap();
            to_global(&hotkey).unwrap_or_else(|e| panic!("{name}: {e}"));
        }
        let global = to_global(&Hotkey::parse("Ctrl+Shift+Win+D").unwrap()).unwrap();
        assert_eq!(
            global.mods,
            Modifiers::CONTROL | Modifiers::SHIFT | Modifiers::META
        );
        assert_eq!(global.key, Code::KeyD);
    }

    #[test]
    fn capture_ignores_modifiers() {
        let keys: Vec<u16> = candidate_keys().collect();
        for modifier in [0x10, 0x11, 0x12, 0x5B, 0xA0] {
            assert!(!keys.contains(&modifier));
        }
        assert!(keys.contains(&0x44));
        assert!(keys.contains(&0x1B), "Esc 用于取消");
    }

    #[test]
    fn second_capture_is_busy() {
        let capture = Capture::default();
        capture.active.store(true, Ordering::SeqCst);
        assert_eq!(capture.run(Duration::from_millis(1)), HotkeyCapture::Busy);
    }
}
