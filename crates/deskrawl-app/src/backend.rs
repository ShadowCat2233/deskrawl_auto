//! 游戏访问的抽象（`docs/app-spec.md` 第 2 节 `GameBackend`）与基于 `GameConnection` 的实现。

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use deskrawl_adapt::{RuntimeField, RuntimeType};
use deskrawl_core::{ContainerKind, EnumCatalog, ItemCatalog, Snapshot};
use deskrawl_exec_proto::ActionsFile;
use deskrawl_game::item_catalog::LocalizationTable;
use deskrawl_game::{
    ByteWrite, CharacterEquipment, FarmSample, GameConnection, GameError, GameInstall, GameModel,
    GameStatus, LockSlot, SaveState, StorageState, WavePlanPreview, discover_executor_entries,
    steam_build_id,
};

use crate::error::AppError;
use crate::hotkey::HotkeyCapture;
use crate::settings::Settings;

/// 连接成功后的游戏信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectInfo {
    /// 游戏进程 PID。
    pub pid: u32,
    /// Steam 构建号（读不到时为 `None`）。
    pub game_build: Option<String>,
}

/// 游戏访问。所有方法都是阻塞调用，应用只在专用阻塞线程中调用它们。
///
/// 与规范草案相比，目录拆为 [`GameBackend::enum_catalog`] 与 [`GameBackend::item_catalog`]：
/// 枚举目录在连接时立即可用，物品目录较慢，在连接后于后台加载。
/// [`GameBackend::runtime_types`] 与 [`GameBackend::game_dir`] 供适配包第 6、7 步使用。
pub trait GameBackend: Send + Sync {
    /// 连接游戏；`pid` 为空时要求恰好一个游戏进程。已有连接时先断开。
    fn connect(&self, pid: Option<u32>) -> Result<ConnectInfo, AppError>;
    /// 读取快照。游戏进程已退出时返回 [`AppError::GameLost`] 并断开。
    fn snapshot(&self) -> Result<Snapshot, AppError>;
    /// 规则引擎的枚举目录。
    fn enum_catalog(&self) -> Result<EnumCatalog, AppError>;
    /// 物品目录（显示名）。
    fn item_catalog(&self) -> Result<ItemCatalog, AppError>;
    /// 运行时观察到的逻辑类型布局（GAP 第 7 步）。
    fn runtime_types(&self) -> Result<Vec<RuntimeType>, AppError>;
    /// 游戏安装目录（GAP 第 6 步）；无法确定时为 `None`。
    fn game_dir(&self) -> Option<PathBuf>;
    /// 断开连接；未连接时什么也不做。
    fn disconnect(&self);
    /// 托管模式用的只读游戏状态（区域、游戏状态等）。
    fn game_state(&self) -> Result<GameStatus, AppError>;

    /// 角色已穿戴装备与基础信息（M11a，只读）。
    fn character_equipment(&self) -> Result<CharacterEquipment, AppError> {
        Err(AppError::Game("当前后端不支持角色装备读取".to_owned()))
    }

    /// 纯外部只读材料计数表中的指定资源名数量（`Ok(None)` 表示结构不可用，调用方可回退背包统计）。
    fn inventory_material_count(&self, _asset: &str) -> Result<Option<i64>, AppError> {
        Ok(None)
    }

    /// 仓库页布局与各页解锁/占用状态（M11b，只读）。
    fn storage_state(&self) -> Result<StorageState, AppError> {
        Err(AppError::Game("当前后端不支持仓库页状态读取".to_owned()))
    }

    /// 当前战斗关卡在线掉落计划预览（M12a，只读，不缓存、不落盘）。
    fn wave_plan_preview(&self) -> Result<WavePlanPreview, AppError> {
        Err(AppError::Game("当前后端不支持掉落计划读取".to_owned()))
    }

    /// 刷图统计与推荐只读样本（M12b，纯只读、不落盘游戏数据）。
    fn farm_sample(&self) -> Result<FarmSample, AppError> {
        Err(AppError::Game("当前后端不支持刷图统计读取".to_owned()))
    }

    /// M13 地图候选列表与世界首领配额（纯只读；不支持的后端返回错误）。
    fn map_candidates(&self) -> Result<Vec<deskrawl_game::MapCandidate>, AppError> {
        Err(AppError::Game("当前后端不支持地图候选读取".to_owned()))
    }

    /// 游戏本地化管理器的本地化表（M12b，用于地图显示名富化，由 app 缓存 60 秒）。
    fn localization_table(&self) -> Result<LocalizationTable, AppError> {
        Err(AppError::Game("当前后端不支持本地化表读取".to_owned()))
    }

    // ---- 写操作（`docs/write-spec.md`；编排在 `writes` 模块） ----

    /// 写入支持不可用的中文原因；可用时为 `None`。未连接时也返回原因。
    fn write_blocker(&self) -> Option<String>;
    /// 写入前置检查所需的游戏状态。
    fn save_state(&self) -> Result<SaveState, AppError>;
    /// 一个格子的锁定状态与身份（只读）。
    fn lock_slot(&self, container: ContainerKind, index: u64) -> Result<LockSlot, AppError>;
    /// 比较并写入锁定字节；`restore` 为测试模式（读回后写回原值）。
    fn write_lock(
        &self,
        container: ContainerKind,
        index: u64,
        intent: &LockSlot,
        value: bool,
        restore: bool,
    ) -> Result<ByteWrite, AppError>;
    /// 把待保存标志置 1；已是 1 时返回 `false`。
    fn mark_save_dirty(&self) -> Result<bool, AppError>;
    /// 游戏存档目录（用于备份）。
    fn save_directories(&self) -> Result<Vec<PathBuf>, AppError>;

    /// 游戏的 Steam AppID（M9b，取自安装目录的 Steam 清单）；无法确定时为 `None`。
    fn steam_app_id(&self) -> Option<u32> {
        self.game_dir()
            .as_deref()
            .and_then(deskrawl_game::steam_app_id)
    }

    /// 可选：只读获取当前运行游戏关联的 SteamID64（17 位数字）；无法只读获取时返回 `None`。
    fn game_steam_id(&self) -> Option<String> {
        None
    }

    /// 本机模式（未加载外部适配包）时从游戏文件在内存中发现执行器入口与 `reads.save_busy`（D-004）。
    fn local_actions(&self) -> Result<ActionsFile, String> {
        Err("当前后端不支持本机发现执行器规则".to_owned())
    }
}

type LocalActionsCache = ((PathBuf, u64, i64), Result<ActionsFile, String>);

/// 基于 `deskrawl-game` 连接的实现：常驻句柄只读，锁定写入经 game 的窄接口临时打开写句柄。
pub struct GameReader {
    game_dir: Option<PathBuf>,
    catalog_cache: PathBuf,
    connection: Mutex<Option<GameConnection>>,
    local_actions: Mutex<Option<LocalActionsCache>>,
}

impl GameReader {
    /// `game_dir` 覆盖自动定位；`catalog_cache` 为物品目录缓存文件（位于数据目录 `runtime` 下）。
    pub fn new(game_dir: Option<PathBuf>, catalog_cache: PathBuf) -> Self {
        Self {
            game_dir,
            catalog_cache,
            connection: Mutex::new(None),
            local_actions: Mutex::new(None),
        }
    }

    fn connection(&self) -> MutexGuard<'_, Option<GameConnection>> {
        self.connection
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn with_connection<T>(
        &self,
        f: impl FnOnce(&mut GameConnection) -> Result<T, GameError>,
    ) -> Result<T, AppError> {
        let mut guard = self.connection();
        let connection = guard.as_mut().ok_or(AppError::NotConnected)?;
        match f(connection) {
            Ok(value) => Ok(value),
            Err(GameError::ProcessExited { pid }) => {
                *guard = None;
                Err(AppError::GameLost { pid })
            }
            Err(other) => Err(AppError::Game(other.to_string())),
        }
    }
}

impl GameBackend for GameReader {
    fn connect(&self, pid: Option<u32>) -> Result<ConnectInfo, AppError> {
        let mut guard = self.connection();
        *guard = None;
        let connection = GameConnection::connect(self.game_dir.as_deref(), pid)
            .map_err(|e| AppError::Game(e.to_string()))?;
        let info = ConnectInfo {
            pid: connection.pid(),
            game_build: steam_build_id(connection.game_dir()),
        };
        *guard = Some(connection);
        Ok(info)
    }

    fn snapshot(&self) -> Result<Snapshot, AppError> {
        self.with_connection(|c| c.snapshot().map(|s| s.to_core()))
    }

    fn enum_catalog(&self) -> Result<EnumCatalog, AppError> {
        self.with_connection(|c| Ok(c.catalog().clone()))
    }

    fn item_catalog(&self) -> Result<ItemCatalog, AppError> {
        let cache = self.catalog_cache.as_path();
        self.with_connection(|c| c.item_catalog(Some(cache)).map(|load| load.catalog))
    }

    fn runtime_types(&self) -> Result<Vec<RuntimeType>, AppError> {
        self.with_connection(|c| Ok(runtime_types_of(&c.layouts().layouts.types)))
    }

    fn game_dir(&self) -> Option<PathBuf> {
        if let Some(connection) = self.connection().as_ref() {
            return Some(connection.game_dir().to_path_buf());
        }
        GameInstall::locate(self.game_dir.as_deref())
            .ok()
            .map(|install| install.root)
    }

    fn disconnect(&self) {
        *self.connection() = None;
        *self
            .local_actions
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }

    fn game_state(&self) -> Result<GameStatus, AppError> {
        self.with_connection(GameConnection::game_state)
    }

    fn character_equipment(&self) -> Result<CharacterEquipment, AppError> {
        self.with_connection(GameConnection::character_equipment)
    }

    fn inventory_material_count(&self, asset: &str) -> Result<Option<i64>, AppError> {
        self.with_connection(|conn| conn.inventory_material_count(asset))
    }

    fn storage_state(&self) -> Result<StorageState, AppError> {
        self.with_connection(GameConnection::storage_state)
    }

    fn wave_plan_preview(&self) -> Result<WavePlanPreview, AppError> {
        self.with_connection(GameConnection::wave_plan_preview)
    }

    fn farm_sample(&self) -> Result<FarmSample, AppError> {
        self.with_connection(GameConnection::farm_sample)
    }

    fn map_candidates(&self) -> Result<Vec<deskrawl_game::MapCandidate>, AppError> {
        self.with_connection(GameConnection::map_candidates)
    }

    fn localization_table(&self) -> Result<LocalizationTable, AppError> {
        self.with_connection(|c| c.read_localization().map(|(table, _)| table))
    }

    fn write_blocker(&self) -> Option<String> {
        match self.connection().as_ref() {
            Some(connection) => connection.write_support().err(),
            None => Some("尚未连接游戏".to_owned()),
        }
    }

    fn save_state(&self) -> Result<SaveState, AppError> {
        self.with_connection(GameConnection::save_state)
    }

    fn lock_slot(&self, container: ContainerKind, index: u64) -> Result<LockSlot, AppError> {
        self.with_connection(|c| c.lock_slot(container, index))
    }

    fn write_lock(
        &self,
        container: ContainerKind,
        index: u64,
        intent: &LockSlot,
        value: bool,
        restore: bool,
    ) -> Result<ByteWrite, AppError> {
        self.with_connection(|c| c.write_lock(container, index, intent, value, restore))
    }

    fn mark_save_dirty(&self) -> Result<bool, AppError> {
        self.with_connection(GameConnection::mark_save_dirty)
    }

    fn save_directories(&self) -> Result<Vec<PathBuf>, AppError> {
        self.with_connection(GameConnection::save_directories)
    }

    fn local_actions(&self) -> Result<ActionsFile, String> {
        let install = GameInstall::locate(self.game_dir.as_deref()).map_err(|e| e.to_string())?;
        let key = assembly_key(&install.root)?;
        {
            let guard = self
                .local_actions
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some((cached_key, result)) = guard.as_ref()
                && cached_key == &key
            {
                return result.clone();
            }
        }
        let result = GameModel::load(&install)
            .map_err(|e| format!("无法加载游戏文件识别执行器入口：{e}"))
            .and_then(|model| {
                discover_executor_entries(&model).map_err(|e| format!("识别执行器入口失败：{e}"))
            })
            .and_then(|entries| {
                entries
                    .to_actions_file()
                    .map_err(|e| format!("生成的执行器规则无效：{e}"))
            });
        *self
            .local_actions
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some((key, result.clone()));
        result
    }
}

/// 读取 `GameAssembly.dll` 的路径、字节数与修改时间（Unix 秒）。
pub(crate) fn assembly_fingerprint(game_dir: &Path) -> Result<(u64, i64), String> {
    let path = game_dir.join("GameAssembly.dll");
    let meta =
        std::fs::metadata(&path).map_err(|e| format!("无法读取 GameAssembly.dll 元数据：{e}"))?;
    let modified = meta
        .modified()
        .map_err(|e| format!("无法读取 GameAssembly.dll 修改时间：{e}"))?;
    let mtime_unix = match modified.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_secs())
            .map_err(|_| "GameAssembly.dll 修改时间超出范围".to_owned())?,
        Err(e) => -i64::try_from(e.duration().as_secs())
            .map_err(|_| "GameAssembly.dll 修改时间超出范围".to_owned())?,
    };
    Ok((meta.len(), mtime_unix))
}

fn assembly_key(game_dir: &Path) -> Result<(PathBuf, u64, i64), String> {
    let (size, mtime) = assembly_fingerprint(game_dir)?;
    Ok((game_dir.to_path_buf(), size, mtime))
}

/// 把连接时推导并已与进程核对的布局整理为第 7 步的运行时记录。
pub fn runtime_types_of(types: &[deskrawl_game::layouts::TypeLayout]) -> Vec<RuntimeType> {
    types
        .iter()
        .map(|ty| RuntimeType {
            key: ty.key.clone(),
            namespace: ty.namespace.clone(),
            name: ty.name.clone(),
            fields: ty
                .fields
                .iter()
                .map(|f| RuntimeField {
                    name: f.name.clone(),
                    offset: f.offset,
                    token: f.token,
                    is_static: f.is_static,
                })
                .collect(),
        })
        .collect()
}

/// 桌面集成：打开文件夹、激活窗口、托盘与老板键。由可执行文件按运行模式提供。
pub trait Desktop: Send + Sync {
    /// 用资源管理器打开目录。
    fn open_folder(&self, path: &Path) -> Result<(), String>;
    /// 把窗口置前；无窗口模式返回 `false`。
    fn activate_window(&self) -> bool;
    /// settings 已改变（在文档锁内调用，不能阻塞）：窗口模式据此重新注册老板键。
    fn settings_changed(&self, _settings: &Settings) {}
    /// 进入组合键捕获模式，最多等待 `timeout`（阻塞调用）。无窗口模式返回
    /// [`HotkeyCapture::NoWindow`]。
    fn capture_hotkey(&self, _timeout: Duration) -> HotkeyCapture {
        HotkeyCapture::NoWindow
    }
    /// 打开独立的 Steam 登录窗口（`docs/steam-spec.md` 第 2 节）。窗口读到会话 Cookie 后调用
    /// [`crate::App::complete_steam_login`]，关闭时调用 [`crate::App::steam_login_closed`]。
    /// 无窗口模式返回原因。
    fn open_steam_login(&self) -> Result<(), String> {
        Err("无窗口模式下不能打开 Steam 登录窗口".to_owned())
    }
    /// 关闭 Steam 登录窗口（退出登录时）；没有打开时什么也不做。
    fn close_steam_login(&self) {}

    /// 通过 Steam 协议启动指定 AppID 的游戏（不写死 AppID）。
    fn launch_steam_game(&self, app_id: u32) -> Result<(), String> {
        let uri = format!("steam://rungameid/{app_id}");
        std::process::Command::new("explorer.exe")
            .arg(&uri)
            .spawn()
            .map(drop)
            .map_err(|e| format!("无法启动 Steam 协议 {uri}：{e}"))
    }

    /// 向已连接且经路径核验的游戏主窗口发送 `WM_CLOSE`（不强制终止进程）。
    fn close_game_window(&self, pid: u32) -> Result<(), String> {
        crate::sys::send_wm_close(pid)
    }

    /// 清理主窗口内置 WebView2 磁盘缓存（仅 HTTP 缓存与 CacheStorage，绝不触碰 Cookie 与凭证）。
    /// 返回清理的目录数；无窗口模式返回 `None`（由路由返回 410 `disabled`）。
    fn clear_webview_cache(&self) -> Option<Result<usize, String>> {
        None
    }
}

/// 用资源管理器打开目录（不等待其退出；资源管理器的退出码不表示成败）。
pub fn open_in_explorer(path: &Path) -> Result<(), String> {
    std::process::Command::new("explorer.exe")
        .arg(path)
        .spawn()
        .map(drop)
        .map_err(|e| format!("无法启动资源管理器：{e}"))
}
