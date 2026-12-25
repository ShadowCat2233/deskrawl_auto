// 托管页纯函数测试：node --test crates/deskrawl-http/web-tests/
// 全部使用虚构数据。

import assert from "node:assert/strict";
import { describe, it } from "node:test";

import {
  awaitRemainingMinutes,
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
