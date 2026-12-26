// 托管页纯函数测试：node --test crates/deskrawl-http/web-tests/
// 全部使用虚构数据。

import assert from "node:assert/strict";
import { describe, it } from "node:test";

import {
  DEEP_STATUS_LABELS,
  STOP_TEXT,
  awaitRemainingMinutes,
  deepRiskySettings,
  executorStatusText,
  isActive,
  itemText,
  managedActions,
  managedStatusText,
  manualReasonText,
  previewLines,
  roundReceiptTitle,
  settingsFromInputs,
  stateLines,
} from "../web/assets/managed.js";

describe("managedActions", () => {
  it("allows run only from idle or paused", () => {
    assert.equal(managedActions({ status: "idle" }).canRun, true);
    assert.equal(managedActions({ status: "idle" }).runLabel, "开始托管");
    assert.equal(managedActions({ status: "paused" }).runLabel, "继续");
    assert.equal(managedActions({ status: "stopped" }).canRun, false);
    assert.equal(managedActions({ status: "observing" }).canRun, false);
    assert.equal(managedActions(null).canRun, true);
  });

  it("pauses and stops only while running", () => {
    const running = managedActions({ status: "awaiting_user" });
    assert.equal(running.canPause, true);
    assert.equal(running.canStop, true);
    assert.equal(running.canEdit, true);
    assert.equal(running.hotReload, true);
    assert.equal(running.canReset, false);
    const rolling = managedActions({ status: "rolling_back" });
    assert.equal(rolling.canPause, false);
    assert.equal(rolling.canStop, false);
    const paused = managedActions({ status: "paused" });
    assert.equal(paused.canPause, false);
    assert.equal(paused.canStop, true);
    assert.equal(paused.canReset, true);
    assert.equal(paused.canEdit, true);
    assert.equal(paused.hotReload, false);
    assert.equal(managedActions({ status: "stopped" }).canStop, false);
  });

  it("offers rollback only before the commit point with managed locks", () => {
    const round = { locked: [{ item: { index: 0 } }], commit: null, outcome: null };
    assert.equal(managedActions({ status: "paused", round }).canRollback, true);
    assert.equal(managedActions({ status: "executing", round }).canRollback, true);
    assert.equal(
      managedActions({ status: "awaiting_user", round: { ...round, commit: { since_ms: 1 } } }).canRollback,
      false,
    );
    assert.equal(managedActions({ status: "paused", round: { ...round, locked: [] } }).canRollback, false);
    assert.equal(managedActions({ status: "paused", round: { ...round, outcome: "stopped" } }).canRollback, false);
    assert.equal(managedActions({ status: "paused" }).canRollback, false);
  });
});

describe("settingsFromInputs", () => {
  it("builds settings and clears the rarity unless salvaging", () => {
    const { settings, errors } = settingsFromInputs({
      action: "sell",
      rarity: "TierA",
      auto_execute: true,
      timeout: "10",
      cycles: "0",
      budget: "30",
    });
    assert.deepEqual(errors, []);
    assert.deepEqual(settings, {
      action: "sell",
      salvage_rarity: null,
      auto_execute: true,
      await_timeout_minutes: 10,
      max_cycles: 0,
      time_budget_minutes: 30,
    });
    assert.equal(
      settingsFromInputs({ action: "deposit", timeout: "10", cycles: "0", budget: "0" }).settings.auto_execute,
      false,
    );
  });

  it("requires a rarity for salvage and checks ranges", () => {
    const { errors } = settingsFromInputs({ action: "salvage", rarity: "", timeout: "0", cycles: "1.5", budget: "" });
    assert.equal(errors.length, 4);
    assert.ok(errors.some((e) => e.includes("品质")));
    assert.ok(errors.some((e) => e.startsWith("等待超时")));
    const ok = settingsFromInputs({ action: "salvage", rarity: "TierA", timeout: "60", cycles: "10000", budget: "10080" });
    assert.deepEqual(ok.errors, []);
    assert.equal(ok.settings.salvage_rarity, "TierA");
  });
});

describe("awaitRemainingMinutes", () => {
  it("counts down from the commit point", () => {
    const state = { status: "awaiting_user", round: { commit: { since_ms: 1_000_000 } } };
    assert.equal(awaitRemainingMinutes(state, { await_timeout_minutes: 10 }, 1_000_000), 10);
    assert.equal(awaitRemainingMinutes(state, { await_timeout_minutes: 10 }, 1_000_000 + 9.5 * 60000), 1);
    assert.equal(awaitRemainingMinutes(state, { await_timeout_minutes: 10 }, 1_000_000 + 11 * 60000), 0);
    assert.equal(awaitRemainingMinutes({ status: "paused" }, {}, 0), null);
  });
});

describe("previewLines", () => {
  it("explains unavailable previews", () => {
    assert.deepEqual(previewLines({ available: false, error: "未连接游戏" }), [
      { kind: "info", text: "无法预览：未连接游戏" },
    ]);
  });

  it("lists refusals before the plan summary", () => {
    const lines = previewLines({
      available: true,
      readiness: null,
      write_refusal: "当前是在线角色",
      summary: "若允许，将锁定 2 件；全部存入",
      plan: { limit: null },
      plan_error: null,
    });
    assert.deepEqual(
      lines.map((l) => l.kind),
      ["warn", "info"],
    );
    assert.ok(lines[1].text.startsWith("若允许"));
    const withProtected = previewLines({
      available: true,
      summary: "全部出售：保留 2 件",
      plan: { hard_protected_count: 2 },
    });
    assert.ok(withProtected.some((l) => l.text.includes("硬保护生效：2 件")));
    const blocked = previewLines({ available: true, readiness: "不在城镇", plan_error: "没有启用的规则" });
    assert.deepEqual(
      blocked.map((l) => l.kind),
      ["warn", "error"],
    );
  });
});

describe("texts", () => {
  it("formats statuses, items, rounds and state lines", () => {
    assert.equal(managedStatusText("awaiting_user"), "等待你操作");
    assert.equal(managedStatusText("other"), "other");
    assert.equal(isActive("verifying"), true);
    assert.equal(isActive("paused"), false);
    assert.equal(itemText({ index: 2, name: "测试剑" }), "测试剑");
    assert.equal(itemText({ index: 2, asset: "Sword_01" }), "Sword_01");
    assert.equal(itemText({ index: 2 }), "第 3 格");
    assert.equal(
      roundReceiptTitle({ status: "stopped", critical: false, round: { number: 3, outcome: "completed", locked: [{}, {}] } }),
      "第 3 轮 · 完成 · 锁定 2 件",
    );
    assert.equal(
      roundReceiptTitle({ status: "paused", critical: true, round: { number: 1, outcome: null, locked: [] } }),
      "第 1 轮 · 已暂停 · 锁定 0 件 · 严重",
    );
    assert.equal(roundReceiptTitle({ id: "managed-x", corrupt: "坏了" }), "回执损坏：managed-x");
    assert.equal(
      roundReceiptTitle({ status: "stopped", check_game: true, round: { number: 4, outcome: "stopped", locked: [] } }),
      "第 4 轮 · 已停止 · 锁定 0 件 · 请检查游戏",
    );
    assert.equal(managedStatusText("executing_bulk"), "自动执行中");
    assert.equal(isActive("executing_bulk"), true);
    assert.equal(managedActions({ status: "executing_bulk" }).canPause, true);
    assert.equal(executorStatusText({ status: "available" }), "可用");
    assert.equal(
      executorStatusText({ status: "unavailable", reason: { kind: "other", detail: "缺少 actions.json" } }),
      "不可用：缺少 actions.json",
    );
    assert.match(manualReasonText({ kind: "drag_not_confirmed" }), /拖拽/);
    assert.match(
      manualReasonText({ kind: "executor_unavailable", reason: { kind: "not_implemented" } }),
      /未实现/,
    );
    assert.deepEqual(stateLines({ stop: "executor_unknown", reason: null, cycles: 0, rounds: 1 }), [
      "结果：执行结果未知，请在游戏中检查背包与仓库",
      "本次已完成 0 轮，累计 1 轮",
    ]);
    assert.deepEqual(stateLines({ stop: "cycle_limit", reason: null, cycles: 2, rounds: 5 }), [
      "结果：达到轮数上限",
      "本次已完成 2 轮，累计 5 轮",
    ]);
  });
});

const LEGACY_INPUTS = {
  action: "deposit",
  rarity: "",
  auto_execute: false,
  timeout: "10",
  cycles: "0",
  budget: "30",
};

function buildDeep(extraDeep = {}, extraTop = {}) {
  const deep = {
    enabled: false,
    strategy: "single_map",
    primary_map_id: "Map_Forest_01",
    ...extraDeep,
  };
  return settingsFromInputs({ ...LEGACY_INPUTS, ...extraTop, deep });
}

describe("M13 deep statuses and actions", () => {
  it("provides Chinese labels for all 9 new statuses", () => {
    const expected = {
      stabilizing: "切场稳定确认中",
      entering_map: "进入目标关卡中",
      in_combat: "刷图进行中",
      advancing_mythic: "神话裂隙推进中",
      recovering_death: "死亡恢复中",
      returning_town: "主动回城中",
      town_native_prep: "回城原生整理中",
      unlocking_batch: "清理批次临时锁定中",
      reconnecting: "断线自动重连中",
    };
    for (const [key, label] of Object.entries(expected)) {
      assert.equal(DEEP_STATUS_LABELS[key], label);
      assert.equal(managedStatusText(key), label);
    }
    assert.equal(STOP_TEXT.returned_to_town, "已回城整理后停止");
    assert.ok(
      stateLines({ stop: "returned_to_town", reason: null, cycles: 2, rounds: 3 }).includes("结果：已回城整理后停止"),
    );
  });

  it("returns active action flags for all 9 new statuses", () => {
    for (const status of Object.keys(DEEP_STATUS_LABELS)) {
      assert.equal(isActive(status), true);
      const a = managedActions({ status });
      assert.deepEqual(
        {
          canRun: a.canRun,
          canPause: a.canPause,
          canStop: a.canStop,
          canEdit: a.canEdit,
          hotReload: a.hotReload,
          canReset: a.canReset,
        },
        { canRun: false, canPause: true, canStop: true, canEdit: true, hotReload: true, canReset: false },
      );
    }
  });
});

describe("M13 settingsFromInputs deep serialization", () => {
  it("keeps legacy output unchanged when deep is not passed", () => {
    const { settings, errors } = settingsFromInputs(LEGACY_INPUTS);
    assert.deepEqual(errors, []);
    assert.equal("deep" in settings, false);
    assert.deepEqual(Object.keys(settings).sort(), [
      "action",
      "auto_execute",
      "await_timeout_minutes",
      "max_cycles",
      "salvage_rarity",
      "time_budget_minutes",
    ]);
  });

  it("produces safe defaults when deep is empty", () => {
    const { settings, errors } = buildDeep();
    assert.deepEqual(errors, []);
    const d = settings.deep;
    assert.equal(d.enabled, false);
    assert.equal(d.strategy, "single_map");
    assert.equal(d.auto_open_chests, false);
    assert.equal(d.auto_reconnect, false);
    assert.equal(d.reconnect_mode, null);
    assert.equal(d.reconnect_slot_index, null);
    assert.equal(d.equip_upgrade.enabled, false);
    assert.equal(d.equip_upgrade.min_power_gain, 1);
    assert.deepEqual(d.equip_upgrade.skip_slots, []);
    assert.equal(d.disposition.enabled, false);
    assert.equal(d.disposition.common, "keep");
    assert.equal(d.disposition.divine, "keep");
    assert.equal(d.disposition.overflow_policy, "pause");
    assert.equal(d.pickup_ground, true);
    assert.equal(d.carriage_collect, true);
  });

  it("parses a complete valid deep configuration and trims map ids", () => {
    const { settings, errors } = buildDeep(
      {
        enabled: true,
        strategy: "dual_map",
        primary_map_id: "  Map_A_1 ",
        secondary_map_id: "Map_B-2",
        target_difficulty: "Nightmare",
        runs_per_difficulty: "4",
        priority: "world_boss_first",
        mythic_start_tier: "3",
        mythic_max_tier: "12",
        mythic_town_every_runs: "0",
        death_policy: "retreat_town",
        wave_stall_seconds: "0",
        pickup_in_field: true,
        auto_open_chests: true,
        chest_interval_ms: "500",
        equip_upgrade: {
          enabled: true,
          min_power_gain: "2.5",
          skip_slots: "Ring2, Boots",
          legendary_classes: ["Fighter"],
          require_counted_affixes: false,
        },
        disposition: { enabled: true, common: "deposit", rare: "salvage", divine: "deposit", overflow_policy: "deposit_only" },
        stop_after_return_town: true,
        auto_reconnect: true,
        reconnect_mode: "Local",
        reconnect_slot_index: "2",
      },
      { auto_execute: true },
    );
    assert.deepEqual(errors, []);
    const d = settings.deep;
    assert.equal(d.primary_map_id, "Map_A_1");
    assert.equal(d.secondary_map_id, "Map_B-2");
    assert.equal(d.target_difficulty, "Nightmare");
    assert.equal(d.runs_per_difficulty, 4);
    assert.equal(d.mythic_start_tier, 3);
    assert.equal(d.mythic_max_tier, 12);
    assert.equal(d.wave_stall_seconds, 0);
    assert.deepEqual(d.equip_upgrade.skip_slots, ["Ring2", "Boots"]);
    assert.deepEqual(d.equip_upgrade.legendary_classes, ["Fighter"]);
    assert.equal(d.equip_upgrade.min_power_gain, 2.5);
    assert.equal(d.disposition.common, "deposit");
    assert.equal(d.disposition.divine, "deposit");
    assert.equal(d.reconnect_mode, "Local");
    assert.equal(d.reconnect_slot_index, 2);
    assert.equal(deepRiskySettings(settings), true);
  });

  it("deepRiskySettings only true when deep enabled and an auto feature on", () => {
    assert.equal(deepRiskySettings(buildDeep().settings), false);
    assert.equal(deepRiskySettings(buildDeep({ enabled: true }).settings), false);
    assert.equal(
      deepRiskySettings(buildDeep({ enabled: false, auto_open_chests: true }, { auto_execute: true }).settings),
      false,
    );
    assert.equal(deepRiskySettings(buildDeep({ enabled: true }, { auto_execute: true }).settings), true);
    assert.equal(deepRiskySettings(buildDeep({ enabled: true, auto_reconnect: true }).settings), true);
    assert.equal(deepRiskySettings(buildDeep({ enabled: true, auto_open_chests: true }).settings), true);
    assert.equal(
      deepRiskySettings(buildDeep({ enabled: true, equip_upgrade: { enabled: true } }).settings),
      true,
    );
    assert.equal(
      deepRiskySettings(buildDeep({ enabled: true, disposition: { enabled: true } }).settings),
      true,
    );
  });
});

describe("M13 deep validation rejections", () => {
  it("rejects divine bucket sell or salvage", () => {
    assert.ok(buildDeep({ disposition: { divine: "sell" } }).errors.some((e) => e.includes("神圣品质桶")));
    assert.ok(buildDeep({ disposition: { divine: "salvage" } }).errors.some((e) => e.includes("神圣品质桶")));
  });

  it("rejects auto reconnect missing mode, missing slot, out of range slot or lowercase mode", () => {
    const missingAll = buildDeep({ auto_reconnect: true }).errors.join("\n");
    assert.match(missingAll, /角色模式/);
    assert.match(missingAll, /槽位序号/);
    assert.ok(buildDeep({ auto_reconnect: true, reconnect_mode: "Local" }).errors.some((e) => e.includes("槽位序号")));
    assert.ok(
      buildDeep({ auto_reconnect: true, reconnect_mode: "Local", reconnect_slot_index: "" }).errors.some((e) =>
        e.includes("槽位序号"),
      ),
    );
    assert.ok(
      buildDeep({ auto_reconnect: true, reconnect_mode: "online", reconnect_slot_index: 0 }).errors.some((e) =>
        e.includes("区分大小写"),
      ),
    );
    assert.ok(
      buildDeep({ auto_reconnect: true, reconnect_mode: "Online", reconnect_slot_index: 16 }).errors.some((e) =>
        e.includes("0–15"),
      ),
    );
  });

  it("rejects dual_map same id or missing required ids when enabled", () => {
    const same = buildDeep({ enabled: true, strategy: "dual_map", primary_map_id: "Same_1", secondary_map_id: "Same_1" });
    assert.ok(same.errors.some((e) => e.includes("不能相同")));
    const missingSecondary = buildDeep({
      enabled: true,
      strategy: "dual_map",
      primary_map_id: "Map_A",
      secondary_map_id: "",
    });
    assert.ok(missingSecondary.errors.some((e) => e.includes("副地图 ID")));
    const missingPrimary = buildDeep({ enabled: true, strategy: "single_map", primary_map_id: "  " });
    assert.ok(missingPrimary.errors.some((e) => e.includes("主地图 ID 必填")));
    // 关闭总开关时不强制策略地图必填。
    assert.deepEqual(buildDeep({ enabled: false, primary_map_id: "" }).errors, []);
  });

  it("rejects illegal map id characters", () => {
    for (const bad of ["map.id", "map id", "../x", "中文图", "a/b"]) {
      assert.ok(buildDeep({ primary_map_id: bad }).errors.some((e) => e.includes("地图 ID")), bad);
    }
    assert.ok(buildDeep({ primary_map_id: "x".repeat(65) }).errors.some((e) => e.includes("地图 ID")));
  });

  it("rejects min_power_gain NaN, Infinity, negative and over-limit", () => {
    for (const bad of ["abc", "", "NaN", "Infinity", "-1", "100001"]) {
      const { errors } = buildDeep({ equip_upgrade: { min_power_gain: bad } });
      assert.ok(errors.some((e) => e.includes("最小提升战力")), `${bad} -> ${JSON.stringify(errors)}`);
    }
  });

  it("rejects mythic max tier below start tier and invalid wave stall", () => {
    assert.ok(buildDeep({ mythic_start_tier: 10, mythic_max_tier: 5 }).errors.some((e) => e.includes("上限层数")));
    assert.ok(buildDeep({ mythic_start_tier: 0 }).errors.some((e) => e.includes("起始层数")));
    assert.ok(buildDeep({ wave_stall_seconds: 15 }).errors.some((e) => e.includes("波次停滞")));
  });

  it("rejects NaN integers and duplicate skip slots", () => {
    assert.ok(buildDeep({ runs_per_difficulty: "abc" }).errors.some((e) => e.includes("每难度局数")));
    assert.ok(buildDeep({ stabilize_samples: 6 }).errors.some((e) => e.includes("稳定采样数")));
    assert.ok(
      buildDeep({ equip_upgrade: { skip_slots: "Ring1,Ring1" } }).errors.some((e) => e.includes("重复")),
    );
  });
});
