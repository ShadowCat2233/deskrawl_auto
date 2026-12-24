//! 托管方法机器码的结构分析（`docs/write-spike.md` 第 1 节的方法，M7 只取写入所需的部分）。
//!
//! 只读取磁盘上的 `GameAssembly.dll` 与 metadata，不读写游戏进程。用于识别存档系统的“忙”与
//! “待保存”标志，以及推出存档目录名。

use std::collections::{BTreeMap, BTreeSet, HashMap};

use iced_x86::{Decoder, DecoderOptions, Instruction, MemorySize, Mnemonic, OpKind, Register};

use crate::error::GameError;
use crate::model::GameModel;
use crate::pe::{PeImage, RuntimeFunction, function_containing};

/// 单个方法最少反汇编的字节数（函数可能被拆成多段展开信息）。
const CODE_WINDOW: u64 = 0x800;
const MAX_INSTRUCTIONS: usize = 4000;
const USAGE_STRING_LITERAL: u64 = 5;

fn invalid(reason: impl Into<String>) -> GameError {
    GameError::InvalidIl2Cpp {
        reason: reason.into(),
    }
}

/// 一个方法代码中观察到的结构特征。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Features {
    /// 直接调用或跳转的目标 VA。
    pub(crate) calls: BTreeSet<u64>,
    /// 对 `[非栈寄存器 + 位移]` 的单字节写入：位移 → 写入的立即数（写寄存器时为 `None`）。
    pub(crate) byte_stores: BTreeMap<i64, BTreeSet<Option<u8>>>,
    /// 第一条 `cmp byte ptr [非栈寄存器 + 位移], 0` 的位移。
    pub(crate) first_byte_test: Option<i64>,
    /// 引用的字符串字面量索引。
    pub(crate) literals: BTreeSet<u32>,
}

impl Features {
    /// 是否有对 `disp` 写入立即数 `value` 的指令。
    pub(crate) fn stores(&self, disp: i64, value: u8) -> bool {
        self.byte_stores
            .get(&disp)
            .is_some_and(|set| set.contains(&Some(value)))
    }
}

/// 在初始化数据节中找出某个镜像的 `Il2CppCodeGenModule`：指向镜像名 C 字符串、且其后的
/// 方法数与 metadata 一致的唯一记录。返回其 VA。
pub(crate) fn find_codegen_module(
    pe: &PeImage,
    image_name: &str,
    method_count: u64,
) -> Result<u64, GameError> {
    let mut needle = image_name.as_bytes().to_vec();
    needle.push(0);
    let mut string_vas = BTreeSet::new();
    for section in pe.sections().iter().filter(|s| s.is_initialized_data()) {
        let len = u64::from(section.raw_size.min(section.virtual_size));
        let data = pe.read_rva(section.virtual_address, len, "数据节")?;
        let mut at = 0;
        while let Some(pos) = data[at..]
            .windows(needle.len())
            .position(|w| w == needle.as_slice())
        {
            if at + pos == 0 || data[at + pos - 1] == 0 {
                string_vas.insert(
                    pe.image_base() + u64::from(section.virtual_address) + (at + pos) as u64,
                );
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
        other => Err(invalid(format!(
            "{image_name} 的代码生成模块候选数为 {}",
            other.len()
        ))),
    }
}

/// 某个镜像全部方法的代码 VA：全局方法索引 → VA（没有代码的方法不列出）。
pub(crate) fn method_addresses(
    model: &GameModel,
    image_name: &str,
) -> Result<HashMap<u32, u64>, GameError> {
    let md = model.metadata();
    let image = md
        .images()
        .iter()
        .find(|i| md.string(i.name_index).ok() == Some(image_name))
        .ok_or_else(|| invalid(format!("metadata 中没有镜像 {image_name}")))?;
    let mut globals = Vec::new();
    if let Some(start) = image.type_start {
        for t in start..start + image.type_count {
            globals.extend(md.method_range(t)?);
        }
    }
    let module = find_codegen_module(model.pe(), image_name, globals.len() as u64)?;
    let pointers = model.pe().u64_at_va(module + 16, "Il2CppCodeGenModule")?;
    let mut out = HashMap::new();
    for global in globals {
        let rid = u64::from(md.method(global)?.token & 0x00FF_FFFF);
        if rid == 0 {
            continue;
        }
        let va = model.pe().u64_at_va(pointers + 8 * (rid - 1), "方法指针")?;
        if va != 0 {
            out.insert(global, va);
        }
    }
    Ok(out)
}

/// 某类型全部方法的代码 VA（`addresses` 由 [`method_addresses`] 给出）。
pub(crate) fn type_method_addresses(
    model: &GameModel,
    addresses: &HashMap<u32, u64>,
    type_index: u32,
) -> Result<Vec<u64>, GameError> {
    Ok(model
        .metadata()
        .method_range(type_index)?
        .filter_map(|g| addresses.get(&g).copied())
        .collect())
}

fn is_stack(register: Register) -> bool {
    matches!(register, Register::RSP | Register::RBP | Register::None)
}

/// 反汇编 `va` 所在函数并提取特征；遇到连续两个 `int3` 视为函数结束。
pub(crate) fn analyze(
    pe: &PeImage,
    functions: &[RuntimeFunction],
    va: u64,
) -> Result<Features, GameError> {
    let rva = pe.va_to_rva(va)?;
    let range = function_containing(functions, rva)
        .ok_or_else(|| invalid(format!("RVA 0x{rva:X} 没有函数展开信息")))?;
    let exact = u64::from(range.end - range.begin);
    let code = match pe.read_rva(range.begin, exact.max(CODE_WINDOW), "代码") {
        Ok(code) => code,
        Err(_) => pe.read_rva(range.begin, exact, "代码")?,
    };
    let start_va = pe.image_base() + u64::from(range.begin);
    let mut decoder = Decoder::with_ip(64, code, start_va, DecoderOptions::NONE);
    let mut instruction = Instruction::default();
    let mut out = Features::default();
    let mut int3_run = 0;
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
            continue;
        }
        int3_run = 0;
        if instruction.is_ip_rel_memory_operand() {
            let target = instruction.ip_rel_memory_address();
            if let Ok(value) = pe.u64_at_va(target, "引用槽")
                && let Some(index) = string_literal_usage(value)
            {
                out.literals.insert(index);
            }
        }
        if matches!(instruction.mnemonic(), Mnemonic::Call | Mnemonic::Jmp)
            && instruction.op0_kind() == OpKind::NearBranch64
        {
            out.calls.insert(instruction.near_branch_target());
        }
        let base = instruction.memory_base();
        if is_stack(base)
            || instruction.is_ip_rel_memory_operand()
            || instruction.op0_kind() != OpKind::Memory
            || instruction.memory_size() != MemorySize::UInt8
        {
            continue;
        }
        let disp = instruction.memory_displacement64() as i64;
        let immediate =
            (instruction.op1_kind() == OpKind::Immediate8).then(|| instruction.immediate8());
        match instruction.mnemonic() {
            Mnemonic::Mov => {
                out.byte_stores.entry(disp).or_default().insert(immediate);
            }
            Mnemonic::Cmp if immediate == Some(0) && out.first_byte_test.is_none() => {
                out.first_byte_test = Some(disp);
            }
            _ => {}
        }
    }
    Ok(out)
}

/// IL2CPP 未初始化的元数据引用槽保存编码值：最低位为 1、高 32 位为 0、第 29–31 位为用途。
fn string_literal_usage(value: u64) -> Option<u32> {
    if value & 1 == 0 || value >> 32 != 0 || value >> 29 != USAGE_STRING_LITERAL {
        return None;
    }
    u32::try_from((value & 0x1FFF_FFFF) >> 1).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pe::DIRECTORY_EXCEPTION;
    use crate::pe::tests::{DATA_RVA, PeBuilder};

    fn put(data: &mut [u8], at: usize, bytes: &[u8]) {
        data[at..at + bytes.len()].copy_from_slice(bytes);
    }

    /// 合成映像：镜像名、代码生成模块记录、一个字面量引用槽、`.pdata` 与一段手写机器码。
    fn image() -> (PeImage, u64) {
        let mut builder = PeBuilder::new();
        let base = builder.image_base + u64::from(DATA_RVA);
        let mut d = vec![0u8; 0x1000];
        put(&mut d, 0, b"Fixture.dll\0");
        put(&mut d, 0x40, &base.to_le_bytes());
        put(&mut d, 0x48, &3u32.to_le_bytes());
        put(&mut d, 0x50, &(base + 0x60).to_le_bytes());
        put(&mut d, 0x60, &(base + 0x200).to_le_bytes());
        put(
            &mut d,
            0x80,
            &((USAGE_STRING_LITERAL << 29) | (7 << 1) | 1).to_le_bytes(),
        );
        put(&mut d, 0x100, &(DATA_RVA + 0x200).to_le_bytes());
        put(&mut d, 0x104, &(DATA_RVA + 0x240).to_le_bytes());
        put(&mut d, 0x108, &DATA_RVA.to_le_bytes());
        let rip_rel = (0x80i32 - (0x200 + 33)).to_le_bytes();
        let code: Vec<u8> = [
            &[0x80, 0xB9, 0xCA, 0, 0, 0, 0][..], // cmp byte ptr [rcx+0CAh],0
            &[0x74, 0x05],                       // je
            &[0xC6, 0x41, 0x5C, 0x01],           // mov byte ptr [rcx+5Ch],1
            &[0xC3],                             // ret
            &[0xC6, 0x40, 0x20, 0x00],           // mov byte ptr [rax+20h],0
            &[0x88, 0x50, 0x21],                 // mov byte ptr [rax+21h],dl
            &[0xE8, 0x16, 0, 0, 0],              // call +0x16
            &[0x48, 0x8B, 0x05],                 // mov rax,[rip+...]
            &rip_rel,
            &[0xC6, 0x44, 0x24, 0x08, 0x01], // mov byte ptr [rsp+8],1（栈，忽略）
            &[0xCC, 0xCC],
            &[0xC6, 0x41, 0x70, 0x01], // int3 之后不再分析
        ]
        .concat();
        put(&mut d, 0x200, &code);
        builder.data = d;
        builder.directories = vec![(DIRECTORY_EXCEPTION, DATA_RVA + 0x100, 12)];
        (PeImage::parse(builder.build()).unwrap(), base)
    }

    #[test]
    fn analyzes_synthetic_method() {
        let (pe, base) = image();
        let functions = pe.runtime_functions().unwrap();
        let f = analyze(&pe, &functions, base + 0x200).unwrap();
        assert_eq!(f.first_byte_test, Some(0xCA));
        assert!(f.stores(0x5C, 1));
        assert!(f.stores(0x20, 0));
        assert_eq!(f.byte_stores[&0x21], BTreeSet::from([None]));
        assert!(!f.byte_stores.contains_key(&8), "栈上的写入不计");
        assert!(!f.byte_stores.contains_key(&0x70));
        assert_eq!(f.calls, BTreeSet::from([base + 0x200 + 26 + 0x16]));
        assert_eq!(f.literals, BTreeSet::from([7]));
        assert!(analyze(&pe, &functions, base + 0x300).is_err());
    }

    #[test]
    fn finds_codegen_module_by_name_and_count() {
        let (pe, base) = image();
        assert_eq!(
            find_codegen_module(&pe, "Fixture.dll", 3).unwrap(),
            base + 0x40
        );
        assert!(find_codegen_module(&pe, "Fixture.dll", 4).is_err());
        assert!(find_codegen_module(&pe, "Other.dll", 3).is_err());
    }

    #[test]
    fn decodes_string_literal_usage() {
        let encoded = (USAGE_STRING_LITERAL << 29) | (42 << 1) | 1;
        assert_eq!(string_literal_usage(encoded), Some(42));
        assert_eq!(string_literal_usage(encoded & !1), None);
        assert_eq!(string_literal_usage((3 << 29) | (42 << 1) | 1), None);
        assert_eq!(string_literal_usage(encoded | (1 << 40)), None);
    }

    #[test]
    fn features_report_immediate_stores() {
        let mut f = Features::default();
        f.byte_stores.entry(0x5C).or_default().insert(Some(1));
        f.byte_stores.entry(0x60).or_default().insert(None);
        assert!(f.stores(0x5C, 1));
        assert!(!f.stores(0x5C, 0));
        assert!(!f.stores(0x60, 1));
    }
}
