//! 与运行中游戏的只读连接（`docs/game-spec.md` 第 3 节）。

use std::collections::BTreeMap;
use std::path::Path;

use deskrawl_core::EnumCatalog;

use crate::bytes::{u16_at, u32_at};
use crate::catalog::enum_catalog;
use crate::error::GameError;
use crate::identify::{LogicalKey, identify};
use crate::il2cpp::{ExpectedClass, RuntimeOffsets, type_info_slots};
use crate::install::{GAME_ASSEMBLY, GameInstall};
use crate::layouts::build_layouts;
use crate::model::GameModel;
use crate::pe::PeImage;
use crate::plan::ReadPlan;
use crate::process::{GameProcess, MemoryReader, find_game_process, read_bytes};
use crate::runtime::RuntimeTypes;
use crate::snapshot::{Snapshot, capture};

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

/// 从游戏文件重新计算布局与枚举目录，核对进程中的模块，推导运行时偏移并定位逻辑类型。
fn locate(
    process: &GameProcess,
    install: &GameInstall,
    base: u64,
) -> Result<(RuntimeTypes, EnumCatalog), GameError> {
    let model = GameModel::load(install)?;
    let logical = identify(&model)?;
    build_layouts(&model, &logical)?;
    let catalog = enum_catalog(&model, &logical)?;
    verify_module_image(process, base, model.pe())?;
    let offsets = RuntimeOffsets::derive(model.pe())?;
    let plan = ReadPlan::build(&model, &logical)?;
    let mut expected = BTreeMap::new();
    for (key, index) in logical.iter() {
        expected.insert(key, ExpectedClass::from_model(&model, key, index)?);
    }
    let slots: BTreeMap<LogicalKey, Vec<u64>> = type_info_slots(model.pe(), &model, &logical)?
        .into_iter()
        .map(|(key, rvas)| (key, rvas.into_iter().map(|r| base + u64::from(r)).collect()))
        .collect();
    let runtime = RuntimeTypes::new(offsets, plan, expected);
    runtime.locate(process, &slots)?;
    Ok((runtime, catalog))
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
}

impl GameConnection {
    /// 连接游戏：`game_dir` 为空时经 Steam 查找；`pid` 为空时要求恰好一个游戏进程。
    pub fn connect(game_dir: Option<&Path>, pid: Option<u32>) -> Result<Self, GameError> {
        let install = GameInstall::locate(game_dir)?;
        let pid = find_game_process(pid)?;
        let process = GameProcess::open(pid)?;
        let module = process.verify_paths(&install.root)?;
        let (runtime, catalog) = locate(&process, &install, module.base)?;
        Ok(Self {
            install,
            process,
            base: module.base,
            runtime,
            catalog,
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

    /// 规则引擎的枚举目录（连接时从 metadata 读出）。
    pub fn catalog(&self) -> &EnumCatalog {
        &self.catalog
    }

    /// 读取快照。
    pub fn snapshot(&mut self) -> Result<Snapshot, GameError> {
        if !self.process.is_running() {
            return Err(GameError::ProcessExited { pid: self.pid() });
        }
        let module = self.process.verify_paths(&self.install.root)?;
        if module.base != self.base {
            (self.runtime, self.catalog) = locate(&self.process, &self.install, module.base)?;
            self.base = module.base;
        }
        capture(&self.process, &self.runtime, self.pid())
    }
}
