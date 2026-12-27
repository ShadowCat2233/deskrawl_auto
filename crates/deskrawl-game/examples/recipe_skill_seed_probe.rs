//! 制作配方（含宝石 10 合 1）与技能配置只读外部验证探针。
//! 只调用 `ReadProcessMemory` 与 `VirtualQueryEx`：不装钩子、不写内存、不调用游戏函数。
//!
//! 用法：
//!   cargo run -p deskrawl-game --example recipe_skill_seed_probe -- [--pid <PID>]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::process::ExitCode;

use deskrawl_game::il2cpp::read_class;
use deskrawl_game::process::{GameProcess, MemoryReader, find_game_process, read_u32, read_u64};
use deskrawl_game::runtime::RuntimeTypes;
use deskrawl_game::{GameConnection, GameInstall, GameModel};

type BoxError = Box<dyn std::error::Error>;

trait ReadExt: MemoryReader {
    fn read_vec(&self, address: u64, len: u64) -> Result<Vec<u8>, deskrawl_game::GameError> {
        let mut buf = vec![0u8; len as usize];
        self.read_raw(address, &mut buf)?;
        Ok(buf)
    }
}
impl<T: MemoryReader + ?Sized> ReadExt for T {}

fn bytemuck_u64_slice(bytes: &[u8]) -> Vec<u64> {
    bytes
        .as_chunks::<8>()
        .0
        .iter()
        .map(|c| u64::from_le_bytes(*c))
        .collect()
}

fn seed_recipe_class(
    process: &GameProcess,
    regions: &[(u64, u64)],
    assets: &HashMap<u64, String>,
) -> Result<u64, BoxError> {
    const CHUNK: u64 = 4 * 1024 * 1024;
    let mut klass_hits: BTreeMap<u64, u32> = BTreeMap::new();
    let mut scanned_bytes = 0u64;
    for &(start, len) in regions {
        let mut off = 0u64;
        while off < len {
            let step = (len - off).min(CHUNK);
            let read_len = (step + 64).min(len - off);
            let base_addr = start + off;
            off += step; // 严格递增推进，杜绝尾部死循环
            let Ok(buf) = process.read_vec(base_addr, read_len) else {
                continue;
            };
            scanned_bytes += step;
            if scanned_bytes % (512 * 1024 * 1024) < step {
                eprintln!("种子扫描进度 ≈ {} MiB", scanned_bytes >> 20);
            }
            let words: Vec<u64> = bytemuck_u64_slice(&buf);
            for (i, w) in words.iter().enumerate() {
                let klass = *w;
                let off8 = i * 8;
                if off8 + 40 > buf.len() {
                    break;
                }
                let out_item = words[i + 4];
                if !assets.contains_key(&out_item) {
                    continue;
                }
                if !(0x10000..0x0000_8000_0000_0000).contains(&klass) {
                    continue;
                }
                let ing_arr = words[i + 3];
                if !(0x10000..0x0000_8000_0000_0000).contains(&ing_arr) {
                    continue;
                }
                let arr_len = read_u32(process, ing_arr + 0x18).unwrap_or(0);
                if !(1..=12).contains(&arr_len) {
                    continue;
                }
                let elem0 = read_u64(process, ing_arr + 0x20).unwrap_or(0);
                let item0 = if elem0 != 0 {
                    read_u64(process, elem0 + 16).unwrap_or(0)
                } else {
                    0
                };
                if assets.contains_key(&item0) {
                    *klass_hits.entry(klass).or_insert(0) += 1;
                }
            }
        }
    }
    let (best, _) = klass_hits
        .into_iter()
        .max_by_key(|(_, count)| *count)
        .ok_or("未找到 RecipeData 内容种子")?;
    Ok(best)
}

fn scan_objects_of_class(
    process: &GameProcess,
    class_va: u64,
    regions: &[(u64, u64)],
) -> BTreeSet<u64> {
    let mut out = BTreeSet::new();
    let needle = class_va.to_le_bytes();
    const CHUNK: u64 = 4 * 1024 * 1024;
    for &(start, len) in regions {
        let mut off = 0u64;
        while off < len {
            let step = (len - off).min(CHUNK);
            let read_len = (step + 64).min(len - off);
            let base_addr = start + off;
            off += step;
            let Ok(buf) = process.read_vec(base_addr, read_len) else {
                continue;
            };
            for (i, chunk) in buf.as_chunks::<8>().0.iter().enumerate() {
                if chunk == &needle {
                    out.insert(base_addr + (i * 8) as u64);
                }
            }
        }
    }
    out
}

fn class_va_for(
    process: &GameProcess,
    model: &GameModel,
    rt: &RuntimeTypes,
    base: u64,
    type_name: &str,
) -> Result<u64, BoxError> {
    let indices: Vec<u32> = model
        .metadata()
        .find_types("", type_name)?
        .into_iter()
        .filter(|&i| {
            model
                .metadata()
                .type_full_name(i)
                .is_ok_and(|f| f == type_name)
        })
        .collect();
    let [idx] = indices.as_slice() else {
        return Err(format!("类型 {type_name} 非唯一").into());
    };
    let byval = model
        .metadata()
        .type_definition(*idx)?
        .byval_type
        .ok_or("缺 byval_type")?;
    let usage = (1u64 << 29) | (u64::from(byval) << 1) | 1;
    let mut found = BTreeSet::new();
    for sec in model
        .pe()
        .sections()
        .iter()
        .filter(|s| s.is_writable() && s.is_initialized_data())
    {
        let len = u64::from(sec.raw_size.min(sec.virtual_size));
        let data = model.pe().read_rva(sec.virtual_address, len, "data")?;
        for (i, chunk) in data.as_chunks::<8>().0.iter().enumerate() {
            if u64::from_le_bytes(*chunk) == usage {
                let va_slot = base + u64::from(sec.virtual_address) + 8 * i as u64;
                let v = read_u64(process, va_slot)?;
                if v != 0 && v & 1 == 0 {
                    let rc = read_class(process, rt.offsets(), v)?;
                    if rc.name == type_name {
                        found.insert(v);
                    }
                }
            }
        }
    }
    let v: Vec<u64> = found.into_iter().collect();
    if v.len() != 1 {
        return Err(format!("{type_name} 类地址不唯一：{v:?}").into());
    }
    Ok(v[0])
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("探针失败：{e}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<(), BoxError> {
    let mut args = std::env::args_os().skip(1);
    let mut pid = None;
    while let Some(a) = args.next() {
        if a == "--pid" {
            pid = args
                .next()
                .and_then(|v| v.to_string_lossy().parse::<u32>().ok());
        }
    }
    let target_pid = find_game_process(pid)?;
    let conn = GameConnection::connect(None, Some(target_pid))?;
    let process = GameProcess::open(target_pid)?;
    let install = GameInstall::from_dir(conn.game_dir())?;
    let model = GameModel::load(&install)?;
    let rt = conn.runtime();
    let base = conn.game_assembly_base();
    let regions = process.readable_regions();
    println!(
        "可读区域数 = {}，总字节 ≈ {} MiB",
        regions.len(),
        regions.iter().map(|r| r.1).sum::<u64>() >> 20
    );

    let assets = match conn.save_system() {
        Ok(aux) => aux.read_item_assets(&process, rt)?,
        Err(e) => return Err(format!("物品字典不可用：{e}").into()),
    };
    println!("物品字典定义数 = {}", assets.len());

    // ---- 1. RecipeData 配方枚举 ----
    let recipe_va = seed_recipe_class(&process, &regions, &assets)?;
    println!("由内容种子确定的 RecipeData 类指针 = {recipe_va:#x}");
    let candidates = scan_objects_of_class(&process, recipe_va, &regions);
    println!("类指针匹配的 RecipeData 对象数 = {}", candidates.len());

    #[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
    struct RecipeSig {
        out_asset: String,
        out_qty: i32,
        gold: i32,
        ingredients: Vec<(String, i32)>,
        out_type: i32,
        out_rarity: i32,
    }

    let mut unique: BTreeMap<RecipeSig, u32> = BTreeMap::new();
    let mut valid_objects = 0usize;
    for obj in candidates {
        let (Ok(ing_arr), Ok(out_item)) =
            (read_u64(&process, obj + 24), read_u64(&process, obj + 32))
        else {
            continue;
        };
        let Some(out_asset) = assets.get(&out_item).cloned() else {
            continue;
        };
        let out_type = i32::try_from(read_u32(&process, out_item + 32)?)?;
        let out_rarity = i32::try_from(read_u32(&process, out_item + 36)?)?;
        let out_qty = i32::try_from(read_u32(&process, obj + 40)?)?;
        let gold = i32::try_from(read_u32(&process, obj + 44)?)?;
        if !(1..=1000).contains(&out_qty) || !(0..=10_000_000).contains(&gold) {
            continue;
        }
        let arr_len = if ing_arr != 0 {
            read_u32(&process, ing_arr + 0x18).unwrap_or(0)
        } else {
            0
        };
        if !(1..=12).contains(&arr_len) {
            continue;
        }
        let mut ingredients = Vec::new();
        let mut ok = true;
        for k in 0..arr_len {
            let elem = read_u64(&process, ing_arr + 0x20 + u64::from(k) * 8).unwrap_or(0);
            let item = read_u64(&process, elem + 16).unwrap_or(0);
            let amount = i32::try_from(read_u32(&process, elem + 24).unwrap_or(0)).unwrap_or(-1);
            let Some(item_asset) = assets.get(&item).cloned() else {
                ok = false;
                break;
            };
            if amount <= 0 || amount > 100_000 {
                ok = false;
                break;
            }
            ingredients.push((item_asset, amount));
        }
        if !ok {
            continue;
        }
        valid_objects += 1;
        let sig = RecipeSig {
            out_asset,
            out_qty,
            gold,
            ingredients,
            out_type,
            out_rarity,
        };
        unique.entry(sig).and_modify(|c| *c += 1).or_insert(1);
    }
    let mut unique_vec: Vec<(&RecipeSig, &u32)> = unique.iter().collect();
    unique_vec.sort_by_key(|(s, _)| (s.out_type != 6, s.out_asset.clone(), s.ingredients.clone()));
    println!(
        "有效唯一配方内容种类 = {}（有效对象总数 {valid_objects}）",
        unique.len()
    );
    for (sig, cnt) in &unique_vec {
        let ings: Vec<String> = sig
            .ingredients
            .iter()
            .map(|(a, n)| format!("{a}×{n}"))
            .collect();
        println!(
            "  产出 {} (Type={}, Rarity={}) ×{} 金币{} | 材料: {} | 实例数 {}",
            sig.out_asset,
            sig.out_type,
            sig.out_rarity,
            sig.out_qty,
            sig.gold,
            ings.join(", "),
            cnt
        );
    }

    // ---- 2. PlayerAbilityBook / PlayerAbilityController 技能只读链 ----
    let book_va = class_va_for(&process, &model, rt, base, "PlayerAbilityBook")?;
    let rc = read_class(&process, rt.offsets(), book_va)?;
    println!(
        "\nPlayerAbilityBook 类={book_va:#x} static_fields={:#x}",
        rc.static_fields
    );
    let book_obj = read_u64(&process, rc.static_fields)?;
    println!("PlayerAbilityBook 单例对象 = {book_obj:#x}");
    if book_obj != 0 && read_u64(&process, book_obj)? == book_va {
        let mza = read_u64(&process, book_obj + 64).unwrap_or(0);
        if mza != 0 {
            let entries = rt.dictionary_entries(&process, mza, 512)?;
            println!("mza 技能字典条目 = {}", entries.len());
            let player = read_u64(&process, book_obj + 72).unwrap_or(0);
            println!("关联 Player = {player:#x}");
            if player != 0 {
                let ctrl = read_u64(&process, player + 1408).unwrap_or(0);
                println!("Player.prg (PlayerAbilityController) = {ctrl:#x}");
                if ctrl != 0 {
                    let mut cur = Vec::new();
                    for (slot, off) in [32u64, 40, 48, 56].into_iter().enumerate() {
                        let ab = read_u64(&process, ctrl + off).unwrap_or(0);
                        if ab == 0 {
                            cur.push(format!("槽{slot}=<空>"));
                        } else {
                            let key = entries
                                .iter()
                                .find(|(_, v)| *v == ab)
                                .and_then(|(k, _)| rt.string(&process, *k, 64).ok())
                                .unwrap_or_else(|| "?".to_owned());
                            cur.push(format!("槽{slot}={key}"));
                        }
                    }
                    println!("当前 4 槽装备：{}", cur.join(" | "));
                }
            }
            let mut rows = Vec::new();
            for (k, v) in &entries {
                let Ok(key) = rt.string(&process, *k, 64) else {
                    continue;
                };
                let name_obj = read_u64(&process, *v + 24).unwrap_or(0);
                let display = if name_obj != 0 {
                    rt.string(&process, name_obj, 64).unwrap_or_default()
                } else {
                    String::new()
                };
                let lvl_req = i32::try_from(read_u32(&process, *v + 56)?)?;
                rows.push((lvl_req, key, display, *v));
            }
            rows.sort();
            for (lvl, key, display, ptr) in rows {
                println!("  key={key:<26} 名称={display:<20} LevelReq={lvl:<3} ptr=0x{ptr:x}");
            }
        }
    }
    Ok(())
}
