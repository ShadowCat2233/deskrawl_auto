//! 分析词条数值包装类型的取值方法：在 `GameAssembly.dll` 中找到“包装类型 → 浮点数”转换方法的
//! 机器码并反汇编，同时反汇编它直接调用的函数（一层）。用于推导 `docs/game-types.md` 中记录的
//! 解码算法，不参与运行时读取。
//!
//! ```text
//! cargo run -p deskrawl-game --example obscured_analysis -- --game <游戏目录> [--depth <调用层数>]
//! ```
//!
//! 步骤：
//! 1. 识别逻辑类型，取词条结构第三个字段（数值）的类型作为包装类型；
//! 2. 在包装类型的方法中找出静态、单参数（包装类型）、返回 `System.Single` 的方法；
//! 3. 在数据节中找到该程序集的 `Il2CppCodeGenModule`（首个成员指向程序集名字符串，第二个成员
//!    为方法指针数，等于该程序集的方法定义数），按方法 token 的行号取方法指针；
//! 4. 反汇编到 `ret`，并按 `--depth` 继续反汇编直接调用的目标。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use deskrawl_game::metadata::element;
use deskrawl_game::{GameInstall, GameModel, LogicalKey, PeImage, identify};
use iced_x86::{Decoder, DecoderOptions, Formatter, Instruction, IntelFormatter, Mnemonic, OpKind};

const USAGE: &str = "用法：obscured_analysis --game <游戏目录> [--depth <调用层数>]";
const MAX_INSTRUCTIONS: usize = 400;
const CODE_WINDOW: u64 = 0x600;

type BoxError = Box<dyn std::error::Error>;

fn parse_args() -> Result<(PathBuf, u32), String> {
    let mut game = None;
    let mut depth = 1;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--game") => game = Some(PathBuf::from(args.next().ok_or("--game 缺少参数")?)),
            Some("--depth") => {
                depth = args
                    .next()
                    .and_then(|v| v.to_str().and_then(|s| s.parse().ok()))
                    .ok_or("--depth 需要一个整数")?;
            }
            _ => return Err(format!("无法识别的参数：{}", arg.to_string_lossy())),
        }
    }
    Ok((game.ok_or("必须指定 --game")?, depth))
}

fn find_codegen_module(pe: &PeImage, image_name: &str, method_count: u64) -> Result<u64, BoxError> {
    let mut needle = image_name.as_bytes().to_vec();
    needle.push(0);
    let mut string_vas = Vec::new();
    for section in pe.sections().iter().filter(|s| s.is_initialized_data()) {
        let len = u64::from(section.raw_size.min(section.virtual_size));
        let data = pe.read_rva(section.virtual_address, len, "数据节")?;
        let mut at = 0;
        while let Some(pos) = data[at..].windows(needle.len()).position(|w| w == needle) {
            let rva = section.virtual_address as usize + at + pos;
            // 只接受前一个字节为 NUL 的完整字符串。
            if at + pos == 0 || data[at + pos - 1] == 0 {
                string_vas.push(pe.image_base() + rva as u64);
            }
            at += pos + 1;
        }
    }
    let mut modules = Vec::new();
    for section in pe.sections().iter().filter(|s| s.is_initialized_data()) {
        let len = u64::from(section.raw_size.min(section.virtual_size));
        let data = pe.read_rva(section.virtual_address, len, "数据节")?;
        for (i, chunk) in data.as_chunks::<8>().0.iter().enumerate() {
            let value = u64::from_le_bytes(*chunk);
            if !string_vas.contains(&value) {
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

fn disassemble(pe: &PeImage, va: u64, title: &str) -> Result<Vec<u64>, BoxError> {
    let rva = pe.va_to_rva(va)?;
    // 函数可能由多个 .pdata 片段组成，按固定窗口读取并以 ret 结束。
    let code = pe.read_rva(rva, CODE_WINDOW, "代码")?;
    println!("\n=== {title} @ RVA 0x{rva:X}（{} 字节） ===", code.len());
    let mut decoder = Decoder::with_ip(64, code, va, DecoderOptions::NONE);
    let mut formatter = IntelFormatter::new();
    let mut text = String::new();
    let mut instruction = Instruction::default();
    let mut calls = Vec::new();
    for _ in 0..MAX_INSTRUCTIONS {
        if !decoder.can_decode() {
            break;
        }
        decoder.decode_out(&mut instruction);
        text.clear();
        formatter.format(&instruction, &mut text);
        println!(
            "  {:08X}  {text}",
            pe.va_to_rva(instruction.ip()).unwrap_or_default()
        );
        if matches!(instruction.mnemonic(), Mnemonic::Call | Mnemonic::Jmp)
            && instruction.op0_kind() == OpKind::NearBranch64
        {
            calls.push(instruction.near_branch_target());
        }
        if instruction.mnemonic() == Mnemonic::Ret {
            break;
        }
    }
    Ok(calls)
}

fn run(game: &Path, depth: u32) -> Result<(), BoxError> {
    let model = GameModel::load(&GameInstall::from_dir(game)?)?;
    let md = model.metadata();
    let logical = identify(&model)?;
    let affix = logical.get(LogicalKey::Affix).ok_or("缺少词条类型")?;
    let fields = model.fields(affix)?;
    let value = fields
        .iter()
        .filter(|f| !f.is_static && !f.is_const)
        .nth(2)
        .ok_or("词条没有第三个字段")?;
    let ty = model.il2cpp_type(value.type_index)?;
    if ty.kind != element::VALUETYPE {
        return Err("词条数值字段不是值类型包装".into());
    }
    let wrapper = u32::try_from(ty.data)?;
    let wrapper_name = md.type_full_name(wrapper)?;
    let image_name = md.image_name_of(wrapper)?.ok_or("包装类型没有所属程序集")?;
    println!("包装类型：{wrapper_name}（{image_name}）");
    for f in model.fields(wrapper)? {
        println!("  字段 {:?} {} {}", f.offset, f.type_name, f.name);
    }

    let image = md
        .images()
        .iter()
        .find(|i| md.string(i.name_index).ok() == Some(image_name))
        .ok_or("找不到程序集")?;
    let mut method_count = 0u64;
    if let Some(start) = image.type_start {
        for t in start..start + image.type_count {
            method_count += md.method_range(t)?.len() as u64;
        }
    }
    let module = find_codegen_module(model.pe(), image_name, method_count)?;
    let pointers = model.pe().u64_at_va(module + 16, "Il2CppCodeGenModule")?;
    println!(
        "代码生成模块 RVA 0x{:X}，方法 {method_count} 个",
        model.pe().va_to_rva(module)?
    );

    let mut queue = Vec::new();
    for method in model.methods(wrapper)? {
        let to_float = method.is_static
            && method.return_type == "System.Single"
            && method.parameters.len() == 1
            && method.parameters[0].type_name == wrapper_name;
        let helper = method.is_static && method.parameters.len() == 2;
        if !to_float && !helper {
            continue;
        }
        let rid = u64::from(method.token & 0x00FF_FFFF);
        let va = model.pe().u64_at_va(pointers + 8 * (rid - 1), "方法指针")?;
        let params: Vec<String> = method
            .parameters
            .iter()
            .map(|p| format!("{} {}", p.type_name, p.name))
            .collect();
        let title = format!(
            "{} {}({}) token=0x{:08X}",
            method.return_type,
            method.name,
            params.join(", "),
            method.token
        );
        queue.push((va, title, 0u32));
    }
    let mut seen = BTreeSet::new();
    while let Some((va, title, level)) = queue.pop() {
        if !seen.insert(va) {
            continue;
        }
        let calls = disassemble(model.pe(), va, &title)?;
        if level < depth {
            for target in calls {
                queue.push((
                    target,
                    format!("被调用函数（第 {} 层）", level + 1),
                    level + 1,
                ));
            }
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    let (game, depth) = match parse_args() {
        Ok(args) => args,
        Err(err) => {
            eprintln!("{err}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(&game, depth) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("错误：{err}");
            ExitCode::FAILURE
        }
    }
}
