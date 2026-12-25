//! 针对正在运行的游戏的只读集成测试。
//!
//! 只有环境变量 `DESKRAWL_GAME_LIVE=1` 时才运行（需要游戏已启动并进入角色），否则打印原因并跳过。
//! 游戏目录取自 `DESKRAWL_GAME_DIR`，未设置时自动查找。

use std::path::PathBuf;

use deskrawl_core::{ContainerKind, EnumKind, RuleSet, label_preview, observed_capacity, preview};
use deskrawl_game::runtime::REQUIRED_AT_CONNECT;
use deskrawl_game::{GameConnection, LogicalKey};

const LIVE_ENV: &str = "DESKRAWL_GAME_LIVE";
const GAME_DIR_ENV: &str = "DESKRAWL_GAME_DIR";

fn live(test: &str) -> Option<Option<PathBuf>> {
    if std::env::var(LIVE_ENV).as_deref() != Ok("1") {
        println!("跳过 {test}：未设置环境变量 {LIVE_ENV}=1（需要游戏正在运行并已进入角色）");
        return None;
    }
    Some(
        std::env::var_os(GAME_DIR_ENV)
            .filter(|d| !d.is_empty())
            .map(PathBuf::from),
    )
}

#[test]
fn connects_and_captures_consistent_snapshot() {
    let Some(dir) = live("connects_and_captures_consistent_snapshot") else {
        return;
    };
    let mut connection = GameConnection::connect(dir.as_deref(), None).unwrap();
    assert_ne!(connection.game_assembly_base(), 0);
    let located: Vec<LogicalKey> = connection
        .runtime()
        .located()
        .iter()
        .map(|l| l.key)
        .collect();
    for key in REQUIRED_AT_CONNECT {
        assert!(located.contains(&key), "{} 未在连接时定位", key.as_str());
    }

    let snapshot = connection.snapshot().unwrap();
    assert!(
        snapshot.complete,
        "快照不完整：{:?}",
        (&snapshot.issues, &snapshot.containers)
    );
    assert_eq!(snapshot.schema, 1);
    assert_eq!(snapshot.pid, connection.pid());
    for container in [&snapshot.containers.inventory, &snapshot.containers.storage] {
        assert!(container.available);
        assert!(container.slot_count > 0);
        assert!(container.slots.windows(2).all(|w| w[0].index < w[1].index));
        for slot in &container.slots {
            assert!(slot.index < container.slot_count);
            assert!(slot.item.is_some(), "格子 {} 缺少物品定义", slot.index);
            if let Some(instance) = &slot.instance {
                assert!(instance.affixes.iter().all(|a| a.value.is_some()));
            }
        }
    }

    // 读取全部物品后，读取中遇到的类型均已核对。
    let located: Vec<LogicalKey> = connection
        .runtime()
        .located()
        .iter()
        .map(|l| l.key)
        .collect();
    let has_items = !snapshot.containers.storage.slots.is_empty()
        || !snapshot.containers.inventory.slots.is_empty();
    if has_items {
        assert!(located.contains(&LogicalKey::Slot));
        assert!(located.contains(&LogicalKey::ItemDefinition));
    }

    // 第二次读取复用已定位的类型，结果的格子分布应一致（游戏处于静止状态时）。
    let again = connection.snapshot().unwrap();
    assert!(again.complete);
    assert_eq!(
        again.containers.storage.slot_count,
        snapshot.containers.storage.slot_count
    );
}

#[test]
fn previews_live_snapshot_with_empty_rules() {
    let Some(dir) = live("previews_live_snapshot_with_empty_rules") else {
        return;
    };
    let mut connection = GameConnection::connect(dir.as_deref(), None).unwrap();
    let snapshot = connection.snapshot().unwrap();
    let catalog = connection.catalog();
    for kind in EnumKind::ALL {
        assert!(!catalog.constants(kind).is_empty(), "{kind:?} 没有常量");
    }
    let core = snapshot.to_core();
    let compiled = RuleSet::default().compile(catalog).unwrap();
    let result = preview(&core, &compiled, catalog);
    let non_empty =
        snapshot.containers.inventory.slots.len() + snapshot.containers.storage.slots.len();
    assert_eq!(result.slots.len(), non_empty);
    assert_eq!(result.totals.matched, 0);
    assert_eq!(result.totals.no_match as usize, non_empty);
    assert!(result.write_allowed);
    for (rarity, count) in observed_capacity(&core, catalog) {
        println!("{rarity}：最多 {count} 条词条");
    }
}

#[test]
fn every_item_has_an_asset_found_in_the_catalog() {
    let Some(dir) = live("every_item_has_an_asset_found_in_the_catalog") else {
        return;
    };
    let mut connection = GameConnection::connect(dir.as_deref(), None).unwrap();
    if let Err(reason) = connection.save_system() {
        panic!("存档系统不可用：{reason}");
    }
    let snapshot = connection.snapshot().unwrap();
    assert!(snapshot.complete, "{:?}", snapshot.issues);
    assert!(snapshot.issues.is_empty(), "{:?}", snapshot.issues);
    let load = connection.item_catalog(None).unwrap();
    let catalog = &load.catalog;
    let language = catalog.default_language().unwrap().to_owned();
    let mut items = 0;
    for container in [&snapshot.containers.inventory, &snapshot.containers.storage] {
        for slot in &container.slots {
            let Some(item) = &slot.item else { continue };
            let asset = item
                .asset
                .as_deref()
                .unwrap_or_else(|| panic!("格子 {} 没有资源名", slot.index));
            assert!(
                catalog.definitions.contains_key(asset),
                "格子 {} 的资源名不在物品目录中",
                slot.index
            );
            assert!(catalog.item_name(asset, &language).is_some());
            items += 1;
        }
    }
    assert!(items > 0, "背包与仓库中没有物品");
    println!("有物品的格子 {items} 个，全部有资源名且在物品目录中");

    let core = snapshot.to_core();
    let compiled = RuleSet::default().compile(connection.catalog()).unwrap();
    let labeled = label_preview(
        preview(&core, &compiled, connection.catalog()),
        catalog,
        None,
    );
    assert!(labeled.slots.iter().all(|s| s.name.is_some()));
}

/// M7 写入支持的只读核对：识别写入所需的字段、读取前置状态、定位一个格子的锁定字节、推出存档
/// 目录。不打开写句柄，不写入。
#[test]
fn identifies_write_support_without_writing() {
    let Some(dir) = live("identifies_write_support_without_writing") else {
        return;
    };
    let mut connection = GameConnection::connect(dir.as_deref(), None).unwrap();
    if let Err(reason) = connection.write_support() {
        panic!("{reason}");
    }
    let state = connection.save_state().unwrap();
    println!(
        "角色模式 {}（在线 {}），游戏中 {}，正在保存 {}，待保存 {:?}",
        state.character_mode, state.online, state.playing, state.saving, state.dirty
    );
    assert!(state.dirty.is_some(), "待保存标志未通过代码核对");
    let snapshot = connection.snapshot().unwrap();
    let first = [
        (ContainerKind::Inventory, &snapshot.containers.inventory),
        (ContainerKind::Storage, &snapshot.containers.storage),
    ]
    .into_iter()
    .find_map(|(kind, c)| c.slots.first().map(|s| (kind, s)));
    if let Some((kind, slot)) = first {
        let lock = connection.lock_slot(kind, slot.index).unwrap();
        assert_eq!(lock.uid_digest.is_some(), slot.uid.is_some());
        let expected = match &slot.instance {
            Some(instance) => instance.locked,
            None => slot.slot_locked,
        };
        assert_eq!(lock.locked, expected);
        println!(
            "格子 {kind:?}#{}：{:?} locked={}",
            slot.index, lock.field, lock.locked
        );
    }
    let dirs = connection.save_directories().unwrap();
    assert!(!dirs.is_empty());
    for dir in &dirs {
        assert!(dir.starts_with(connection.game_dir()) && dir.is_dir());
    }
    println!("推出存档目录 {} 个", dirs.len());
}

/// M8 托管模式的只读状态：各部分都能读到，且不打开写句柄。
#[test]
fn reads_game_state_without_writing() {
    let Some(dir) = live("reads_game_state_without_writing") else {
        return;
    };
    let mut connection = GameConnection::connect(dir.as_deref(), None).unwrap();
    let status = connection.game_state().unwrap();
    println!(
        "游戏状态 {:?}，区域 {:?}，本局计划 {:?}（波次 {:?}），玩家 {:?}，马车 {:?}/{:?}，完成界面 {:?}",
        status.game_state,
        status.area,
        status.run_active,
        status.waves,
        status.player,
        status.carriage_items,
        status.carriage_capacity,
        status.completion_shown
    );
    assert!(status.issues.is_empty(), "{:?}", status.issues);
    assert!(status.game_state.is_some());
    assert!(status.area.is_some());
    assert!(status.automation.is_some_and(|a| !a.tables.is_empty()));
    assert!(status.completion_shown.is_some());
    let catalog = connection.item_catalog(None).unwrap().catalog;
    for key in deskrawl_game::item_catalog::UI_TEXT_KEYS {
        assert!(catalog.ui_texts.contains_key(key), "本地化表中缺少按钮键");
    }
}

#[test]
fn memory_localization_matches_asset_files() {
    let Some(dir) = live("memory_localization_matches_asset_files") else {
        return;
    };
    let connection = GameConnection::connect(dir.as_deref(), None).unwrap();
    let (table, current) = connection.read_localization().unwrap();
    let catalog = connection.item_catalog(None).unwrap().catalog;
    println!(
        "内存本地化表：{} 种语言，{} 个键，当前语言 {current:?}",
        table.languages().len(),
        table.keys().count()
    );
    for language in &catalog.languages {
        assert!(
            table.languages().contains(language),
            "内存中缺少语言 {language}"
        );
    }
    let (mut same, mut differ) = (0, 0);
    for (asset, names) in &catalog.definitions {
        if !table.contains(asset) {
            continue;
        }
        for (language, name) in names {
            if table.localize(asset, language) == *name {
                same += 1;
            } else {
                differ += 1;
            }
        }
    }
    println!("物品名（以资源名为键）：与文件路线一致 {same}，不一致 {differ}");
    assert!(same > 0);
    assert_eq!(differ, 0);
}
