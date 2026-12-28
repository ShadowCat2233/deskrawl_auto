//! 与运行中游戏的连接（`docs/game-spec.md` 第 3 节）。常驻句柄只读；M7 的锁定写入见
//! [`GameConnection::write_lock`]。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use deskrawl_core::{ContainerKind, EnumCatalog};

use crate::auxiliary::{
    AuxiliaryRuntime, AuxiliaryType, LOCALIZATION_MANAGER, SAVE_SYSTEM,
    identify_localization_manager, identify_save_system,
};
use crate::bytes::{u16_at, u32_at};
use crate::catalog::enum_catalog;
use crate::character::{self, CharacterEquipment, CharacterRuntime};
use crate::error::GameError;
use crate::farm::{FarmRuntime, FarmTypes};
use crate::game_state::{GameStatus, StateRuntime, StateTypes};
use crate::identify::{LogicalKey, identify};
use crate::il2cpp::{ExpectedClass, RuntimeOffsets, type_info_slots_for};
use crate::install::{GAME_ASSEMBLY, GameInstall};
use crate::item_catalog::{
    CatalogInputs, CatalogLoad, DATA_DIR, LocalizationTable, build_from_files, load_or_build,
};
use crate::layouts::{Layouts, build_layouts};
use crate::model::GameModel;
use crate::pe::PeImage;
use crate::plan::ReadPlan;
use crate::process::{GameProcess, MemoryReader, find_game_process, read_bytes};
use crate::process::{MemoryWriter, ProcessWriter};
use crate::runtime::RuntimeTypes;
use crate::snapshot::lock_target;
use crate::snapshot::{AssetSource, Snapshot, capture_with_assets};
use crate::storage::{self, StorageRuntime, StorageState};
use crate::wave_plan::{WavePlanRuntime, WavePlanTypes};
use crate::write::{
    ByteWrite, LockField, LockSlot, SaveState, WriteRuntime, compare_and_write,
    identify_game_manager, identify_save_fields, save_directories, slot_identity, uid_digest,
};

const HEADER_PROBE: u64 = 0x400;

/// 核对进程中模块的 PE 头与磁盘文件一致：时间戳、映像大小、校验和、入口点与节数。
pub fn verify_module_image(
    mem: &(impl MemoryReader + ?Sized),
    base: u64,
    pe: &PeImage,
) -> Result<(), GameError> {
    let mismatch = |reason: String| GameError::ModuleMismatch {
        name: GAME_ASSEMBLY.to_owned(),
        reason,
    };
    let memory = read_bytes(mem, base, HEADER_PROBE)?;
    let file = pe.bytes();
    if memory.get(..2) != Some(b"MZ") {
        return Err(mismatch("内存中没有 MZ 头".to_owned()));
    }
    let lfanew = u64::from(u32_at(&memory, 0x3C, "模块 DOS 头")?);
    if lfanew != u64::from(u32_at(file, 0x3C, "文件 DOS 头")?) {
        return Err(mismatch("NT 头位置不同".to_owned()));
    }
    let optional = lfanew + 24;
    let checks: [(&str, u64, u8); 5] = [
        ("节数", lfanew + 6, 2),
        ("时间戳", lfanew + 8, 4),
        ("入口点", optional + 16, 4),
        ("映像大小", optional + 56, 4),
        ("校验和", optional + 64, 4),
    ];
    for (name, at, width) in checks {
        let (a, b) = if width == 2 {
            (
                u32::from(u16_at(&memory, at, "模块 PE 头")?),
                u32::from(u16_at(file, at, "文件 PE 头")?),
            )
        } else {
            (
                u32_at(&memory, at, "模块 PE 头")?,
                u32_at(file, at, "文件 PE 头")?,
            )
        };
        if a != b {
            return Err(mismatch(format!("{name}：进程中 0x{a:X}，文件中 0x{b:X}")));
        }
    }
    Ok(())
}

/// 辅助类型与物品目录的建表输入；不可用时保存原因，不影响连接。
#[derive(Debug)]
struct Auxiliary {
    save: Result<AuxiliaryRuntime, String>,
    inventory_materials: Result<AuxiliaryRuntime, String>,
    localization: Result<AuxiliaryRuntime, String>,
    inputs: Result<CatalogInputs, String>,
    write: Result<WriteRuntime, String>,
    state: StateRuntime,
    character: CharacterRuntime,
    storage: StorageRuntime,
    wave_plan: WavePlanRuntime,
    farm: FarmRuntime,
    world_boss: crate::map_target::WorldBossRuntime,
}

/// 辅助类型错误只保留原因部分，其余错误保留完整文本。
fn reason(err: GameError) -> String {
    reason_ref(&err)
}

fn reason_ref(err: &GameError) -> String {
    match err {
        GameError::AuxiliaryType { reason, .. } => reason.clone(),
        other => other.to_string(),
    }
}

/// 写入相关的错误不得带出内存地址（回执与日志只记中文原因）。
fn sanitize(err: GameError) -> GameError {
    let target = |reason: String| GameError::WriteTarget { reason };
    match err {
        GameError::MemoryRead { code, .. } => target(format!(
            "读取游戏内存失败（错误码 {code}），目标对象可能已被释放"
        )),
        GameError::InvalidAddress { .. } => {
            target("游戏对象的指针无效，目标对象可能已被释放".to_owned())
        }
        GameError::InvalidObject { .. } => target("游戏对象的结构无效".to_owned()),
        other => other,
    }
}

fn container_key(container: ContainerKind) -> LogicalKey {
    match container {
        ContainerKind::Inventory => LogicalKey::Inventory,
        ContainerKind::Storage => LogicalKey::Storage,
    }
}

/// 从游戏文件重新计算布局与枚举目录，核对进程中的模块，推导运行时偏移并定位逻辑类型；
/// 同时识别辅助类型。
fn locate(
    process: &GameProcess,
    install: &GameInstall,
    base: u64,
) -> Result<(RuntimeTypes, EnumCatalog, Auxiliary, Layouts), GameError> {
    let model = GameModel::load(install)?;
    let logical = identify(&model)?;
    let layouts = build_layouts(&model, &logical)?;
    let catalog = enum_catalog(&model, &logical)?;
    verify_module_image(process, base, model.pe())?;
    let offsets = RuntimeOffsets::derive(model.pe())?;
    let plan = ReadPlan::build(&model, &logical)?;
    let mut expected = BTreeMap::new();
    for (key, index) in logical.iter() {
        expected.insert(key, ExpectedClass::from_model(&model, key, index)?);
    }
    let save = identify_save_system(&model, &logical);
    let inventory_materials = crate::auxiliary::identify_inventory_materials(&model);
    let localization = identify_localization_manager(&model);
    let manager = identify_game_manager(&model);
    let state = StateTypes::identify(&model);
    let character_types = character::identify(&model);
    let storage_types = storage::identify(&model, logical.get(LogicalKey::Slot));
    let wave_plan_types = WavePlanTypes::identify(&model);
    let farm_types = FarmTypes::identify(&model);
    let world_boss_types = crate::map_target::WorldBossTypes::identify(&model);
    let mut indices: Vec<u32> = logical.iter().map(|(_, index)| index).collect();
    indices.extend(save.iter().chain(&localization).map(|t| t.index));
    indices.extend(inventory_materials.iter().map(|t| t.index));
    indices.extend(manager.iter().map(|(t, _)| t.index));
    indices.extend(state.indices());
    indices.extend(character_types.indices());
    indices.extend(storage_types.indices());
    indices.extend(wave_plan_types.indices());
    indices.extend(farm_types.indices());
    indices.extend(world_boss_types.indices());
    let by_index = type_info_slots_for(model.pe(), &model, &indices)?;
    let addresses = |index: u32| -> Option<Vec<u64>> {
        by_index
            .get(&index)
            .map(|rvas| rvas.iter().map(|r| base + u64::from(*r)).collect())
    };
    let slots: BTreeMap<LogicalKey, Vec<u64>> = logical
        .iter()
        .filter_map(|(key, index)| addresses(index).map(|a| (key, a)))
        .collect();
    let runtime = RuntimeTypes::new(offsets, plan, expected);
    runtime.locate(process, &slots)?;
    let auxiliary = |ty: Result<AuxiliaryType, GameError>| {
        let ty = ty.map_err(reason)?;
        match addresses(ty.index) {
            Some(slots) => Ok(AuxiliaryRuntime::new(ty, slots)),
            None => Err("GameAssembly.dll 中没有该类型的类型信息引用槽".to_owned()),
        }
    };
    let write = match &save {
        Ok(save_ty) => identify_save_fields(&model, &logical, save_ty)
            .map_err(reason)
            .and_then(|fields| {
                let (ty, manager_fields) = manager.map_err(|e| format!("{e}"))?;
                Ok(WriteRuntime::new(
                    fields,
                    auxiliary(Ok(ty))?,
                    manager_fields,
                ))
            }),
        Err(err) => Err(format!("{SAVE_SYSTEM}不可用：{}", reason_ref(err))),
    };
    let aux = Auxiliary {
        save: auxiliary(save),
        inventory_materials: auxiliary(inventory_materials),
        localization: auxiliary(localization),
        inputs: CatalogInputs::from_model(&model, &logical, &catalog).map_err(reason),
        write: write.map_err(|r| format!("写入所需的游戏结构无法识别：{r}")),
        state: state.into_runtime(addresses),
        character: character_types.into_runtime(addresses),
        storage: storage_types.into_runtime(addresses),
        wave_plan: wave_plan_types.into_runtime(addresses),
        farm: farm_types.into_runtime(addresses),
        world_boss: world_boss_types.into_runtime(addresses),
    };
    Ok((runtime, catalog, aux, layouts))
}

/// 与运行中游戏的只读连接。类型定位在连接时完成并缓存；游戏进程退出后失效，
/// `GameAssembly.dll` 基址变化时自动重新定位。
#[derive(Debug)]
pub struct GameConnection {
    install: GameInstall,
    process: GameProcess,
    base: u64,
    runtime: RuntimeTypes,
    catalog: EnumCatalog,
    aux: Auxiliary,
    layouts: Layouts,
    /// 按结构推出的存档目录（首次需要时计算并缓存）。
    save_dirs: Option<Vec<PathBuf>>,
}

impl GameConnection {
    /// 连接游戏：`game_dir` 为空时经 Steam 查找；`pid` 为空时要求恰好一个游戏进程。
    pub fn connect(game_dir: Option<&Path>, pid: Option<u32>) -> Result<Self, GameError> {
        let install = GameInstall::locate(game_dir)?;
        let pid = find_game_process(pid)?;
        let process = GameProcess::open(pid)?;
        let module = process.verify_paths(&install.root)?;
        let (runtime, catalog, aux, layouts) = locate(&process, &install, module.base)?;
        Ok(Self {
            install,
            process,
            base: module.base,
            runtime,
            catalog,
            aux,
            layouts,
            save_dirs: None,
        })
    }

    /// 游戏进程 PID。
    pub fn pid(&self) -> u32 {
        self.process.pid()
    }

    /// 游戏目录。
    pub fn game_dir(&self) -> &Path {
        &self.install.root
    }

    /// `GameAssembly.dll` 在进程中的基址。
    pub fn game_assembly_base(&self) -> u64 {
        self.base
    }

    /// 运行时类型表。
    pub fn runtime(&self) -> &RuntimeTypes {
        &self.runtime
    }

    /// 连接时从游戏文件推导、并已与进程中模块核对的布局；用于与适配包 `layouts.json` 比对
    /// （GAP 第 7 步）。读取内存始终使用这份本地推导的布局。
    pub fn layouts(&self) -> &Layouts {
        &self.layouts
    }

    /// 规则引擎的枚举目录（连接时从 metadata 读出）。
    pub fn catalog(&self) -> &EnumCatalog {
        &self.catalog
    }

    /// 存档系统；不可用时为原因。
    pub fn save_system(&self) -> Result<&AuxiliaryRuntime, &str> {
        self.aux.save.as_ref().map_err(String::as_str)
    }

    /// 本地化管理器；不可用时为原因。
    pub fn localization_manager(&self) -> Result<&AuxiliaryRuntime, &str> {
        self.aux.localization.as_ref().map_err(String::as_str)
    }

    /// 读取内存中本地化管理器的全部语言表与当前语言（用于核对，以及 CSV 缺失时的回退）。
    pub fn read_localization(&self) -> Result<(LocalizationTable, Option<String>), GameError> {
        let manager = self
            .localization_manager()
            .map_err(|reason| GameError::AuxiliaryType {
                what: LOCALIZATION_MANAGER,
                reason: reason.to_owned(),
            })?;
        manager.read_localization(&self.process, &self.runtime)
    }

    /// 加载物品目录：`cache`（调用方给出的本地数据目录中的路径）与来源指纹一致时直接使用；
    /// 否则从资源文件重建（CSV 本地化表缺失时改用内存中的本地化管理器）并写回缓存。
    pub fn item_catalog(&self, cache: Option<&Path>) -> Result<CatalogLoad, GameError> {
        let icon_dir = cache
            .and_then(|p| p.parent())
            .map(|dir| dir.join("item-icons"));
        self.item_catalog_with_icons(cache, icon_dir.as_deref())
    }

    /// 加载物品目录，并在给出 `icon_cache_dir` 时同步提取运行时物品图标 PNG（失败不阻断目录）。
    pub fn item_catalog_with_icons(
        &self,
        cache: Option<&Path>,
        icon_cache_dir: Option<&Path>,
    ) -> Result<CatalogLoad, GameError> {
        let inputs = self
            .aux
            .inputs
            .as_ref()
            .map_err(|reason| GameError::CatalogData {
                reason: reason.clone(),
            })?;
        let data_dir = self.install.root.join(DATA_DIR);
        let fallback = || self.read_localization().map(|(table, _)| table);
        let load = load_or_build(&self.install, cache, || {
            build_from_files(&data_dir, inputs, Some(&fallback)).map(|build| build.catalog)
        })?;
        if let Some(icon_dir) = icon_cache_dir {
            // 图标提取失败只跳过，不阻断物品目录加载。
            let _ = crate::item_catalog::extract_icons_from_files(
                &data_dir,
                inputs,
                &load.catalog.source,
                icon_dir,
            );
        }
        Ok(load)
    }

    /// 确认进程仍在运行；`GameAssembly.dll` 基址变化时重新定位。
    fn refresh(&mut self) -> Result<(), GameError> {
        if !self.process.is_running() {
            return Err(GameError::ProcessExited { pid: self.pid() });
        }
        let module = self.process.verify_paths(&self.install.root)?;
        if module.base != self.base {
            (self.runtime, self.catalog, self.aux, self.layouts) =
                locate(&self.process, &self.install, module.base)?;
            self.base = module.base;
            self.save_dirs = None;
        }
        Ok(())
    }

    /// 写入支持是否可用；不可用时为中文原因（只影响写入，不影响读取）。
    pub fn write_support(&self) -> Result<(), String> {
        self.writes().map(|_| ()).map_err(|e| e.to_string())
    }

    fn writes(&self) -> Result<(&WriteRuntime, &AuxiliaryRuntime), GameError> {
        let save = self
            .aux
            .save
            .as_ref()
            .map_err(|r| GameError::WriteUnavailable {
                reason: format!("{SAVE_SYSTEM}不可用：{r}"),
            })?;
        let write = self
            .aux
            .write
            .as_ref()
            .map_err(|r| GameError::WriteUnavailable { reason: r.clone() })?;
        Ok((write, save))
    }

    /// 读取写入前置检查所需的状态：角色模式、游戏状态、存档系统的“忙”与“待保存”标志。
    pub fn save_state(&mut self) -> Result<SaveState, GameError> {
        self.refresh()?;
        let (write, save) = self.writes()?;
        write
            .state(&self.process, &self.runtime, save)
            .map_err(sanitize)
    }

    /// 读取托管模式用的只读游戏状态（`docs/managed-spec.md`）。各部分独立读取，失败的部分为
    /// `None` 并记入 `issues`；只有进程退出或模块变化无法重新定位时返回错误。
    pub fn game_state(&mut self) -> Result<GameStatus, GameError> {
        self.refresh()?;
        let mut status = self.aux.state.read(&self.process, &self.runtime);
        // 当前地图原生资产键复用 farm 采集器已缓存/自洽定位的 SSO 名称偏移与地图资产名集合。
        match self
            .aux
            .farm
            .active_map_asset_key(&self.process, self.runtime.offsets())
        {
            Ok(key) => status.active_map_key = key,
            Err(e @ GameError::ProcessExited { .. }) => return Err(e),
            Err(e) => status.issues.push(reason(e)),
        }
        Ok(status)
    }

    /// 读取一个格子的锁定状态与身份（只读）。
    pub fn lock_slot(
        &mut self,
        container: ContainerKind,
        index: u64,
    ) -> Result<LockSlot, GameError> {
        self.refresh()?;
        let target = lock_target(
            &self.process,
            &self.runtime,
            container_key(container),
            index,
        )
        .map_err(sanitize)?;
        let asset = self.aux.save.as_ref().ok().and_then(|save| {
            save.asset_of(&self.process, &self.runtime, target.definition)
                .ok()
                .flatten()
        });
        Ok(LockSlot {
            field: if target.instance {
                LockField::Instance
            } else {
                LockField::Slot
            },
            locked: target.locked,
            uid_digest: target.uid.as_deref().map(uid_digest),
            asset,
            identity: slot_identity(target.definition, target.uid.as_deref()),
        })
    }

    /// 把 `intent`（由 [`GameConnection::lock_slot`] 取得）所指格子的锁定字节从 `intent.locked`
    /// 改为 `value`（`docs/write-spec.md` 1.3 第 4–5 步）。重新定位格子并核对身份，另开写句柄
    /// 比较并写入、读回，用完立即关闭。`restore` 为真时是测试模式：读回一致后立即写回原值。
    pub fn write_lock(
        &mut self,
        container: ContainerKind,
        index: u64,
        intent: &LockSlot,
        value: bool,
        restore: bool,
    ) -> Result<ByteWrite, GameError> {
        self.refresh()?;
        self.writes()?;
        let target = lock_target(
            &self.process,
            &self.runtime,
            container_key(container),
            index,
        )
        .map_err(sanitize)?;
        let field = if target.instance {
            LockField::Instance
        } else {
            LockField::Slot
        };
        if field != intent.field
            || slot_identity(target.definition, target.uid.as_deref()) != intent.identity
        {
            return Err(GameError::WriteTarget {
                reason: "格子内容已变化：物品定义或 uid 与意图不一致".to_owned(),
            });
        }
        let writer = ProcessWriter::open(self.pid())?;
        compare_and_write(&writer, target.address, intent.locked, value, restore).map_err(sanitize)
    }

    /// 把存档系统的“待保存”标志置 1（`docs/write-spec.md` 1.3 第 6 步）。已是 1 时返回
    /// `Ok(false)`；标志未通过代码核对时返回 [`GameError::WriteUnavailable`]，不写入。
    pub fn mark_save_dirty(&mut self) -> Result<bool, GameError> {
        self.refresh()?;
        let (write, save) = self.writes()?;
        let Some(address) = write
            .dirty_address(&self.process, &self.runtime, save)
            .map_err(sanitize)?
        else {
            return Err(GameError::WriteUnavailable {
                reason: "待保存标志未通过代码核对，不写入".to_owned(),
            });
        };
        let writer = ProcessWriter::open(self.pid())?;
        match read_bytes(&writer, address, 1).map_err(sanitize)?.first() {
            Some(1) => Ok(false),
            Some(0) => {
                writer.write_raw(address, &[1]).map_err(sanitize)?;
                match read_bytes(&writer, address, 1).map_err(sanitize)?.first() {
                    Some(1) => Ok(true),
                    other => Err(GameError::WriteTarget {
                        reason: format!("写入待保存标志后读回不一致：{other:?}"),
                    }),
                }
            }
            other => Err(GameError::WriteTarget {
                reason: format!("待保存标志的值 {other:?} 不是布尔值"),
            }),
        }
    }

    /// 按结构推出的存档目录（绝对路径）。首次调用需要反汇编游戏代码，较慢，结果会缓存。
    pub fn save_directories(&mut self) -> Result<Vec<PathBuf>, GameError> {
        if let Some(dirs) = &self.save_dirs {
            return Ok(dirs.clone());
        }
        let (_, save) = self.writes()?;
        let ty = save.ty().clone();
        let model = GameModel::load(&self.install)?;
        let dirs = save_directories(&model, &ty, &self.install.root)?;
        self.save_dirs = Some(dirs.clone());
        Ok(dirs)
    }

    /// 读取角色已穿戴装备与基础信息（`docs/m11a-spec.md` 第 2 节，只读）。
    pub fn character_equipment(&mut self) -> Result<CharacterEquipment, GameError> {
        self.refresh()?;
        let save = self.aux.save.as_ref().ok();
        Ok(self.aux.character.read(&self.process, &self.runtime, save))
    }

    /// 纯外部只读读取材料计数表 `Inventory` 中指定资源名物品的数量（金币等材料若走独立表则各自对应）；
    /// 字典中不存在该项返回 `Ok(Some(0))`，结构不可用时返回错误。
    pub fn inventory_material_count(&mut self, asset: &str) -> Result<Option<i64>, GameError> {
        self.refresh()?;
        let save = self.aux.save.as_ref().map_err(|e| {
            crate::auxiliary::aux("inventory_materials", format!("物品字典不可用：{e}"))
        })?;
        let mats = self.aux.inventory_materials.as_ref().map_err(|e| {
            crate::auxiliary::aux("inventory_materials", format!("材料计数结构不可用：{e}"))
        })?;
        let Some(item_obj) = save.item_object_by_asset(&self.process, &self.runtime, asset)? else {
            return Ok(Some(0));
        };
        let n = mats.material_count_of_item(&self.process, &self.runtime, item_obj)?;
        Ok(Some(n.unwrap_or(0)))
    }

    /// 读取在线关卡波次掉落计划预览（`docs/m12a-spec.md`，纯只读，不留本地历史）。
    pub fn wave_plan_preview(&mut self) -> Result<crate::wave_plan::WavePlanPreview, GameError> {
        self.refresh()?;
        Ok(self
            .aux
            .wave_plan
            .read(&self.process, self.runtime.offsets()))
    }

    /// 读取刷图统计与推荐所需的全容器观测、等级经验、地图元数据与计划收益（纯只读）。
    pub fn farm_sample(&mut self) -> Result<crate::farm::FarmSample, GameError> {
        self.refresh()?;
        let status = self.aux.state.read(&self.process, &self.runtime);
        self.aux
            .farm
            .read(&self.process, self.runtime.offsets(), &status)
    }

    /// 深度托管选图用的地图候选只读列表与世界首领配额三元组（`docs/m13-spec.md` 第 6.2 节，纯只读）。
    pub fn map_candidates(&mut self) -> Result<Vec<crate::map_target::MapCandidate>, GameError> {
        let sample = self.farm_sample()?;
        let boss = match self.aux.world_boss.read(&self.process, &self.runtime) {
            Ok(b) => b,
            Err(e @ GameError::ProcessExited { .. }) => return Err(e),
            Err(_) => None,
        };
        Ok(crate::map_target::build_map_candidates(&sample.maps, boss))
    }

    /// 读取仓库页与格位布局（`docs/m11b-spec.md` 第 2 节，只读）。
    pub fn storage_state(&mut self) -> Result<StorageState, GameError> {
        self.refresh()?;
        let save = self.aux.save.as_ref().ok();
        Ok(self.aux.storage.read(&self.process, &self.runtime, save))
    }

    /// 读取快照，并经存档系统附上物品定义的资源名（存档系统不可用时记一条快照级问题）。
    pub fn snapshot(&mut self) -> Result<Snapshot, GameError> {
        self.refresh()?;
        let unavailable;
        let assets = match &self.aux.save {
            Ok(save) => AssetSource::SaveSystem(save),
            Err(reason) => {
                unavailable = format!("{SAVE_SYSTEM}不可用：{reason}");
                AssetSource::Unavailable(&unavailable)
            }
        };
        capture_with_assets(&self.process, &self.runtime, assets, self.pid())
    }
}
