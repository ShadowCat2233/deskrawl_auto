//! 与运行中游戏的只读连接（`docs/game-spec.md` 第 3 节）。

use std::collections::BTreeMap;
use std::path::Path;

use deskrawl_core::EnumCatalog;

use crate::auxiliary::{
    AuxiliaryRuntime, AuxiliaryType, LOCALIZATION_MANAGER, SAVE_SYSTEM,
    identify_localization_manager, identify_save_system,
};
use crate::bytes::{u16_at, u32_at};
use crate::catalog::enum_catalog;
use crate::error::GameError;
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
use crate::runtime::RuntimeTypes;
use crate::snapshot::{AssetSource, Snapshot, capture_with_assets};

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
    localization: Result<AuxiliaryRuntime, String>,
    inputs: Result<CatalogInputs, String>,
}

/// 辅助类型错误只保留原因部分，其余错误保留完整文本。
fn reason(err: GameError) -> String {
    match err {
        GameError::AuxiliaryType { reason, .. } => reason,
        other => other.to_string(),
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
    let localization = identify_localization_manager(&model);
    let mut indices: Vec<u32> = logical.iter().map(|(_, index)| index).collect();
    indices.extend(save.iter().chain(&localization).map(|t| t.index));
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
    let aux = Auxiliary {
        save: auxiliary(save),
        localization: auxiliary(localization),
        inputs: CatalogInputs::from_model(&model, &logical, &catalog).map_err(reason),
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
        let inputs = self
            .aux
            .inputs
            .as_ref()
            .map_err(|reason| GameError::CatalogData {
                reason: reason.clone(),
            })?;
        let fallback = || self.read_localization().map(|(table, _)| table);
        load_or_build(&self.install, cache, || {
            build_from_files(&self.install.root.join(DATA_DIR), inputs, Some(&fallback))
                .map(|build| build.catalog)
        })
    }

    /// 读取快照，并经存档系统附上物品定义的资源名（存档系统不可用时记一条快照级问题）。
    pub fn snapshot(&mut self) -> Result<Snapshot, GameError> {
        if !self.process.is_running() {
            return Err(GameError::ProcessExited { pid: self.pid() });
        }
        let module = self.process.verify_paths(&self.install.root)?;
        if module.base != self.base {
            (self.runtime, self.catalog, self.aux, self.layouts) =
                locate(&self.process, &self.install, module.base)?;
            self.base = module.base;
        }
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
