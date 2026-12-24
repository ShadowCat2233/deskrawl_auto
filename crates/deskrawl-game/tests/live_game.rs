//! 针对正在运行的游戏的只读集成测试。
//!
//! 只有环境变量 `DESKRAWL_GAME_LIVE=1` 时才运行（需要游戏已启动并进入角色），否则打印原因并跳过。
//! 游戏目录取自 `DESKRAWL_GAME_DIR`，未设置时自动查找。

use std::path::PathBuf;

use deskrawl_core::{EnumKind, RuleSet, observed_capacity, preview};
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
