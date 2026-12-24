//! 分析物品定义显示名的组合规则（`docs/game-types.md` M5b 一节）：反汇编物品定义上返回字符串
//! （或物品定义）的方法，并把 IL2CPP 元数据引用槽（类型信息、方法定义、字符串字面量）与直接调用
//! 目标标注为名称。用于推导与核对，不参与运行时读取。输出中的游戏文本只打印到控制台。
//!
//! ```text
//! cargo run -p deskrawl-game --example display_name_analysis -- --game <游戏目录>
//!     [--type <类型全名> --method <方法名>]... [--depth <层数>]
//! ```
//!
//! 不给出 `--type`/`--method` 时分析物品定义上所有无参、返回 `System.String` 或物品定义的方法，
//! 以及单个 `System.String` 参数、返回 `System.String` 的方法。`--depth` 继续反汇编被调用的
//! 托管方法（默认 0）。

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use deskrawl_game::catalog::field_enum_constants;
use deskrawl_game::pe::function_containing;
use deskrawl_game::{GameInstall, GameModel, LogicalKey, PeImage, identify};
use iced_x86::{Decoder, DecoderOptions, Formatter, Instruction, IntelFormatter, Mnemonic, OpKind};

const USAGE: &str = "用法：display_name_analysis --game <游戏目录> [--type <类型全名> --method <方法名>]... [--depth <层数>]";
const MAX_INSTRUCTIONS: usize = 2000;
const IMAGES: [&str; 4] = [
    "Assembly-CSharp.dll",
    "Assembly-CSharp-firstpass.dll",
    "mscorlib.dll",
    "UnityEngine.CoreModule.dll",
];
/// 编译器会把函数拆成多个 `.pdata` 片段，因此从函数起点按固定窗口反汇编，遇到连续的
/// `int3` 填充时停止。
const CODE_WINDOW: u64 = 0x800;
const STRING_LITERALS: u64 = 0;
const STRING_LITERAL_DATA: u64 = 1;
const USAGE_TYPE_INFO: u64 = 1;
const USAGE_IL2CPP_TYPE: u64 = 2;
const USAGE_METHOD_DEF: u64 = 3;
const USAGE_FIELD_INFO: u64 = 4;
const USAGE_STRING_LITERAL: u64 = 5;
const USAGE_METHOD_REF: u64 = 6;

type BoxError = Box<dyn std::error::Error>;

struct Args {
    game: PathBuf,
    targets: Vec<(String, String)>,
    depth: u32,
}

fn parse_args() -> Result<Args, String> {
    let mut game = None;
    let mut targets = Vec::new();
    let mut pending_type = None;
    let mut depth = 0;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        let mut value = |name: &str| {
            args.next()
                .and_then(|v| v.into_string().ok())
                .ok_or(format!("{name} 缺少参数"))
        };
        match arg.to_str() {
            Some("--game") => game = Some(PathBuf::from(value("--game")?)),
            Some("--type") => pending_type = Some(value("--type")?),
            Some("--method") => {
                let ty = pending_type.clone().ok_or("--method 之前需要 --type")?;
                targets.push((ty, value("--method")?));
            }
            Some("--depth") => {
                depth = value("--depth")?
                    .parse()
                    .map_err(|_| "--depth 需要整数".to_owned())?;
            }
            _ => return Err(format!("无法识别的参数：{}", arg.to_string_lossy())),
        }
    }
    Ok(Args {
        game: game.ok_or("必须指定 --game")?,
        targets,
        depth,
    })
}

/// metadata 中的字符串字面量表（第 0 节为字面量记录，第 1 节为字面量数据）。
struct Literals {
    data: Vec<u8>,
    table: (u64, u64, u64),
    blob: (u64, u64),
}

impl Literals {
    fn open(path: &Path) -> Result<Self, BoxError> {
        let data = std::fs::read(path)?;
        let section = |i: u64| -> Result<(u64, u64, u64), BoxError> {
            let at = (8 + 12 * i) as usize;
            let word = |o: usize| -> Result<u64, BoxError> {
                let b = data.get(at + o..at + o + 4).ok_or("metadata 头不完整")?;
                Ok(u64::from(u32::from_le_bytes([b[0], b[1], b[2], b[3]])))
            };
            Ok((word(0)?, word(4)?, word(8)?))
        };
        let table = section(STRING_LITERALS)?;
        let (offset, size, _) = section(STRING_LITERAL_DATA)?;
        Ok(Self {
            data,
            table,
            blob: (offset, size),
        })
    }

    fn u32_at(&self, at: u64) -> Option<u64> {
        let at = usize::try_from(at).ok()?;
        let b = self.data.get(at..at + 4)?;
        Some(u64::from(u32::from_le_bytes([b[0], b[1], b[2], b[3]])))
    }

    /// 记录为 8 字节（长度、数据索引）或 4 字节（只有数据索引，长度由下一条推出）。
    fn get(&self, index: u64) -> Option<String> {
        let (offset, size, count) = self.table;
        if index >= count || count == 0 {
            return None;
        }
        let record = size / count;
        let (start, len) = if record == 8 {
            let at = offset + index * 8;
            (self.u32_at(at + 4)?, self.u32_at(at)?)
        } else {
            let start = self.u32_at(offset + index * 4)?;
            let end = if index + 1 < count {
                self.u32_at(offset + (index + 1) * 4)?
            } else {
                self.blob.1
            };
            (start, end.checked_sub(start)?)
        };
        let begin = usize::try_from(self.blob.0 + start).ok()?;
        let bytes = self.data.get(begin..begin + usize::try_from(len).ok()?)?;
        Some(String::from_utf8_lossy(bytes).into_owned())
    }
}

fn find_codegen_module(pe: &PeImage, image_name: &str, method_count: u64) -> Result<u64, BoxError> {
    let mut needle = image_name.as_bytes().to_vec();
    needle.push(0);
    let mut string_vas = BTreeSet::new();
    for section in pe.sections().iter().filter(|s| s.is_initialized_data()) {
        let len = u64::from(section.raw_size.min(section.virtual_size));
        let data = pe.read_rva(section.virtual_address, len, "数据节")?;
        let mut at = 0;
        while let Some(pos) = data[at..].windows(needle.len()).position(|w| w == needle) {
            if at + pos == 0 || data[at + pos - 1] == 0 {
                string_vas
                    .insert(pe.image_base() + (section.virtual_address as usize + at + pos) as u64);
            }
            at += pos + 1;
        }
    }
    let mut modules = Vec::new();
    for section in pe.sections().iter().filter(|s| s.is_initialized_data()) {
        let len = u64::from(section.raw_size.min(section.virtual_size));
        let data = pe.read_rva(section.virtual_address, len, "数据节")?;
        for (i, chunk) in data.as_chunks::<8>().0.iter().enumerate() {
            if !string_vas.contains(&u64::from_le_bytes(*chunk)) {
                continue;
            }
            let va = pe.image_base() + u64::from(section.virtual_address) + 8 * i as u64;
            if u64::from(pe.u32_at_va(va + 8, "Il2CppCodeGenModule")?) == method_count {
                modules.push(va);
            }
        }
    }
    match modules.as_slice() {
        [one] => Ok(*one),
        other => Err(format!("{image_name} 的代码生成模块候选数为 {}", other.len()).into()),
    }
}

struct Names {
    by_va: HashMap<u64, String>,
    by_name: HashMap<(String, String), Vec<u64>>,
}

fn method_label(model: &GameModel, global: u32) -> Result<(String, String, String), BoxError> {
    let md = model.metadata();
    let method = md.method(global)?;
    let ty = method.declaring_type.ok_or("方法没有声明类型")?;
    let type_name = md.type_full_name(ty)?;
    let name = md.string(method.name_index)?.to_owned();
    let params: Vec<String> = md
        .method_parameters(method)
        .iter()
        .map(|p| model.type_name_by_index(p.type_index))
        .collect::<Result<_, _>>()?;
    let ret = match method.return_type {
        Some(t) => model.type_name_by_index(t)?,
        None => "System.Void".to_owned(),
    };
    Ok((
        type_name.clone(),
        name.clone(),
        format!("{ret} {type_name}::{name}({})", params.join(", ")),
    ))
}

fn method_names(model: &GameModel) -> Result<Names, BoxError> {
    let md = model.metadata();
    let mut names = Names {
        by_va: HashMap::new(),
        by_name: HashMap::new(),
    };
    for image_name in IMAGES {
        let Some(image) = md
            .images()
            .iter()
            .find(|i| md.string(i.name_index).ok() == Some(image_name))
        else {
            continue;
        };
        let Some(start) = image.type_start else {
            continue;
        };
        let mut methods = Vec::new();
        for t in start..start + image.type_count {
            methods.extend(md.method_range(t)?);
        }
        let module = find_codegen_module(model.pe(), image_name, methods.len() as u64)?;
        let pointers = model.pe().u64_at_va(module + 16, "Il2CppCodeGenModule")?;
        for global in methods {
            let rid = u64::from(md.method(global)?.token & 0x00FF_FFFF);
            let va = model.pe().u64_at_va(pointers + 8 * (rid - 1), "方法指针")?;
            if va == 0 {
                continue;
            }
            let (ty, name, label) = method_label(model, global)?;
            names.by_va.entry(va).or_insert(label);
            names.by_name.entry((ty, name)).or_default().push(va);
        }
    }
    Ok(names)
}

fn describe_usage(model: &GameModel, literals: &Literals, value: u64) -> Option<String> {
    if value & 1 == 0 || value >> 32 != 0 {
        return None;
    }
    let usage = value >> 29;
    let index = (value & 0x1FFF_FFFF) >> 1;
    let index32 = u32::try_from(index).ok()?;
    match usage {
        USAGE_TYPE_INFO | USAGE_IL2CPP_TYPE => model
            .type_name_by_index(index32)
            .ok()
            .map(|n| format!("类型 {n}")),
        USAGE_METHOD_DEF => method_label(model, index32)
            .ok()
            .map(|(_, _, l)| format!("方法 {l}")),
        USAGE_STRING_LITERAL => literals.get(index).map(|s| format!("字符串 {s:?}")),
        USAGE_FIELD_INFO => Some(format!("字段引用 #{index}")),
        USAGE_METHOD_REF => Some(format!("泛型方法引用 #{index}")),
        _ => None,
    }
}

fn disassemble(
    model: &GameModel,
    literals: &Literals,
    names: &Names,
    va: u64,
    title: &str,
) -> Result<Vec<u64>, BoxError> {
    let pe = model.pe();
    let rva = pe.va_to_rva(va)?;
    let functions = pe.runtime_functions()?;
    let range = function_containing(&functions, rva).ok_or("找不到函数范围")?;
    let len = u64::from(range.end - range.begin).max(CODE_WINDOW);
    let code = pe.read_rva(range.begin, len, "代码")?;
    println!("\n=== {title} @ RVA 0x{:X} ===", range.begin);
    let mut int3_run = 0;
    let start_va = pe.image_base() + u64::from(range.begin);
    let mut decoder = Decoder::with_ip(64, code, start_va, DecoderOptions::NONE);
    let mut formatter = IntelFormatter::new();
    let mut text = String::new();
    let mut instruction = Instruction::default();
    let mut calls = Vec::new();
    for _ in 0..MAX_INSTRUCTIONS {
        if !decoder.can_decode() {
            break;
        }
        decoder.decode_out(&mut instruction);
        if instruction.mnemonic() == Mnemonic::Int3 {
            int3_run += 1;
            if int3_run >= 2 {
                break;
            }
        } else {
            int3_run = 0;
        }
        text.clear();
        formatter.format(&instruction, &mut text);
        let mut note = String::new();
        if instruction.is_ip_rel_memory_operand() {
            let target = instruction.ip_rel_memory_address();
            if let Ok(value) = pe.u64_at_va(target, "引用槽")
                && let Some(d) = describe_usage(model, literals, value)
            {
                note = format!("    ; {d}");
            }
        }
        if matches!(instruction.mnemonic(), Mnemonic::Call | Mnemonic::Jmp)
            && instruction.op0_kind() == OpKind::NearBranch64
        {
            let target = instruction.near_branch_target();
            if let Some(name) = names.by_va.get(&target) {
                note = format!("    ; {name}");
                calls.push(target);
            }
        }
        println!(
            "  {:08X}  {text}{note}",
            pe.va_to_rva(instruction.ip()).unwrap_or_default()
        );
    }
    Ok(calls)
}

fn run(args: &Args) -> Result<(), BoxError> {
    let install = GameInstall::from_dir(&args.game)?;
    let model = GameModel::load(&install)?;
    let literals = Literals::open(&install.global_metadata)?;
    println!(
        "字符串字面量 {} 条，记录 {} 字节",
        literals.table.2,
        literals.table.1.checked_div(literals.table.2).unwrap_or(0)
    );
    let names = method_names(&model)?;
    let mut targets = args.targets.clone();
    if targets.is_empty() {
        let logical = identify(&model)?;
        let definition = logical
            .get(LogicalKey::ItemDefinition)
            .ok_or("缺少物品定义")?;
        let def_name = model.type_info(definition)?.full_name;
        println!("\n{def_name} 的实例字段：");
        for f in model.fields(definition)? {
            if f.is_static || f.is_const {
                continue;
            }
            let offset = f.offset.map(|o| format!("0x{o:X}")).unwrap_or_default();
            print!("  {offset:>6}  {} {}", f.type_name, f.name);
            if let Ok(constants) = field_enum_constants(&model, LogicalKey::ItemDefinition, &f) {
                let list: Vec<String> = constants.iter().map(|(n, v)| format!("{n}={v}")).collect();
                print!("  [{}]", list.join(", "));
            }
            println!();
        }
        for m in model.methods(definition)? {
            let no_params = m.parameters.is_empty()
                && (m.return_type == "System.String" || m.return_type == def_name);
            let one_string = m.parameters.len() == 1
                && m.parameters[0].type_name == "System.String"
                && m.return_type == "System.String";
            if no_params || one_string {
                targets.push((def_name.clone(), m.name));
            }
        }
    }
    let mut queue = Vec::new();
    for (ty, method) in &targets {
        let vas = names
            .by_name
            .get(&(ty.clone(), method.clone()))
            .ok_or_else(|| format!("找不到方法 {ty}::{method} 的代码"))?;
        for &va in vas {
            queue.push((va, 0u32));
        }
    }
    let mut seen = BTreeSet::new();
    while let Some((va, level)) = queue.pop() {
        if !seen.insert(va) {
            continue;
        }
        let title = names.by_va.get(&va).cloned().unwrap_or_default();
        let calls = disassemble(&model, &literals, &names, va, &title)?;
        if level < args.depth {
            queue.extend(calls.into_iter().map(|c| (c, level + 1)));
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(args) => args,
        Err(err) => {
            eprintln!("{err}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("错误：{err}");
            ExitCode::FAILURE
        }
    }
}
