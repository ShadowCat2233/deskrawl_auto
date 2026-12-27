// 前端纯函数测试：node --test crates/deskrawl-http/web-tests/
// 全部使用虚构数据。

import assert from "node:assert/strict";
import { describe, it } from "node:test";

import {
  SseParser,
  actionText,
  backoffDelay,
  capacityFromInputs,
  checkText,
  clampHits,
  conditionText,
  describePath,
  draftFromRule,
  documentWarnings,
  emptyRule,
  enumOptions,
  equipOwnerText,
  equipSlotText,
  formatPower,
  powerDeltaText,
  powerScoreText,
  errorFromResponse,
  errorSummary,
  filterActive,
  filterSlots,
  formatTime,
  formatValue,
  gameStatusText,
  labelOf,
  layoutContainer,
  logQueryString,
  moveItem,
  namedText,
  newRuleId,
  observedCapacity,
  outcomeText,
  rarityTiers,
  ruleFromDraft,
  slotLocked,
  slotName,
  slotRarity,
  sortSlots,
  batchOutcomeText,
  itemOutcomeText,
  lockPlan,
  persistenceText,
  plannedCount,
  receiptItemText,
  receiptTitle,
  buildRarityThemeCss,
  categoryText,
  iconFallbackText,
  isValidIconAsset,
  slotCategory,
  writeItem,
  captureText,
  repositoryValid,
  shellLines,
  updateActions,
  updateStatusText,
} from "../web/assets/logic.js";

function slot({ container = "inventory", index = 0, outcome = "no_match", name, rarity, base, affixes = 0, locked = false, slotLockedFlag = false, type = "TypeBlade" } = {}) {
  return {
    container,
    index,
    outcome,
    name,
    item: {
      count: 1,
      slot_locked: slotLockedFlag,
      definition: {
        item_type: { value: 1, name: type },
        equip_slot: { value: 1, name: "SlotHand" },
        base_rarity: base ?? { value: 0, name: "TierPlain" },
        classes: { value: 0, names: [] },
        max_stack: 1,
      },
      instance_state: rarity ? "present" : "none",
      instance: rarity
        ? {
            item_level: 10,
            rarity,
            locked,
            affixes: Array.from({ length: affixes }, () => ({ stat: { value: 1, name: "StatA" }, kind: { value: 0, name: "KindFlat" }, value: 1 })),
          }
        : null,
      issues: [],
    },
    explanations: [],
  };
}

describe("格式化", () => {
  it("词条数值去掉浮点误差", () => {
    assert.equal(formatValue(0.05000000074505806), "0.05");
    assert.equal(formatValue(12), "12");
    assert.equal(formatValue(-0.00001), "0");
    assert.equal(formatValue(1.23456), "1.2346");
    assert.equal(formatValue(null), "数值无效");
    assert.equal(formatValue(undefined), "数值无效");
  });

  it("枚举值优先显示名", () => {
    assert.equal(namedText({ value: 3, name: "TierGrand", label: "宏伟" }), "宏伟");
    assert.equal(namedText({ value: 3, name: "TierGrand" }), "TierGrand");
    assert.equal(namedText({ value: 3, name: null }), "#3");
    assert.equal(namedText(null), "");
  });

  it("动作、结果与运算的中文", () => {
    assert.equal(actionText("move_to_storage"), "移到仓库");
    assert.equal(actionText("other"), "other");
    assert.equal(outcomeText("no_match"), "无规则命中");
    assert.equal(outcomeText("unknown"), "未知");
  });

  it("判定检查的说明", () => {
    assert.equal(checkText({ subject: "rarity", result: "true" }), "品质 ✓");
    assert.equal(checkText({ subject: "stat", index: 1, result: "false" }), "条件 2 ✗");
    assert.equal(checkText({ subject: "hits", hits: 1, unknown: 1, min_hits: 2, result: "unknown" }), "命中 1/2，未知 1 ?");
    assert.equal(checkText({ subject: "hits", hits: 2, unknown: 0, min_hits: 2, result: "true" }), "命中 2/2 ✓");
  });

  it("条件摘要", () => {
    assert.equal(conditionText({ stat: "StatA", kind: null, op: "gte", value: 10 }, "力量"), "力量 ≥ 10");
    assert.equal(conditionText({ stat: "StatB", kind: "KindPct", op: "between", value: 0.05, value2: 0.2 }), "StatB（KindPct） 区间 0.05–0.2");
  });

  it("本地时间格式", () => {
    assert.match(formatTime("2026-12-24T08:00:00.000Z"), /^2026-12-2[45] \d{2}:\d{2}:\d{2}$/);
    assert.equal(formatTime("not a time"), "not a time");
    assert.equal(formatTime(""), "");
  });

  it("连接状态", () => {
    assert.equal(gameStatusText({ status: "connected", pid: 7 }), "已连接（PID 7）");
    assert.equal(gameStatusText(undefined), "未连接");
    assert.equal(gameStatusText({ status: "failed" }), "连接失败");
  });

  it("文档状态提示", () => {
    assert.deepEqual(documentWarnings({ settings: "ok", rules: "ok" }), []);
    const warnings = documentWarnings({ settings: "corrupt", rules: "too_new" });
    assert.equal(warnings.length, 2);
    assert.match(warnings[0], /^设置文件已损坏/);
    assert.match(warnings[1], /^规则文件由更新版本/);
    const comboWarnings = documentWarnings({ affix_combos: "corrupt" });
    assert.equal(comboWarnings.length, 1);
    assert.match(comboWarnings[0], /^词条组合文件已损坏/);
  });
});

describe("错误映射", () => {
  it("规则校验错误带中文位置", () => {
    const info = errorFromResponse(400, {
      error: { code: "rule_invalid", message: "规则校验失败。" },
      errors: [
        { path: "rule.min_hits", message: "品质 TierGrand 最多 1 条词条……" },
        { path: "rule.stats[1].value2", message: "between 必须提供上限" },
      ],
    });
    assert.equal(info.code, "rule_invalid");
    assert.equal(info.sessionExpired, false);
    assert.deepEqual(
      info.errors.map((e) => e.where),
      ["规则 · 命中数量", "规则 · 条件 2 · 上限"],
    );
    assert.equal(errorSummary(info), "规则校验失败。");
  });

  it("会话失效", () => {
    const info = errorFromResponse(403, {
      error: { code: "invalid_token", message: "会话已失效，请重新打开助手页面。" },
      session_expired: true,
    });
    assert.equal(info.sessionExpired, true);
  });

  it("detail 拼在固定文案之后", () => {
    const info = errorFromResponse(409, { error: { code: "conflict", message: "文档已被修改或无法写入，请刷新后重试。" }, detail: "revision 不符" });
    assert.equal(errorSummary(info), "文档已被修改或无法写入，请刷新后重试。revision 不符");
  });

  it("没有 JSON 时按状态码与 code 表回退", () => {
    assert.equal(errorFromResponse(502, null).message, "请求失败（HTTP 502）。");
    assert.equal(errorFromResponse(409, { error: { code: "busy" } }).message, "当前操作尚未完成，请稍候。");
  });

  it("路径说明", () => {
    assert.equal(describePath("$"), "整个文档");
    assert.equal(describePath("document.rules[0].filter.rarities[2]"), "导入文档 · 规则 1 · 筛选 · 品质 3");
    assert.equal(describePath("rules[3].name"), "规则 4 · 名称");
    assert.equal(describePath("document.affix_capacity.TierGrand"), "导入文档 · 词条容量 · TierGrand");
  });
});

describe("事件流", () => {
  it("解析分块到达的事件并忽略心跳", () => {
    const parser = new SseParser();
    assert.deepEqual(parser.push(": ping\n\nevent: state\ndata: {\"a\""), []);
    assert.deepEqual(parser.push(":1}\n\n"), [{ event: "state", data: '{"a":1}' }]);
    assert.deepEqual(parser.push("data: x\r\ndata: y\r\n\r\n"), [{ event: "message", data: "x\ny" }]);
  });

  it("\\r\\n 跨块拆开时不产生空事件", () => {
    const parser = new SseParser();
    assert.deepEqual(parser.push("event: snapshot\r"), []);
    assert.deepEqual(parser.push("\ndata: {}\r"), []);
    assert.deepEqual(parser.push("\n\r\n"), [{ event: "snapshot", data: "{}" }]);
  });

  it("指数退避最长 30 秒", () => {
    assert.deepEqual([0, 1, 2, 3, 4, 5, 6, 50].map(backoffDelay), [1000, 2000, 4000, 8000, 16000, 30000, 30000, 30000]);
  });
});

describe("格子筛选", () => {
  const grand = { value: 3, name: "TierGrand", label: "宏伟" };
  const slots = [
    slot({ index: 0, outcome: "match", name: "阿尔法之刃", rarity: grand, affixes: 3 }),
    slot({ index: 1, outcome: "unknown", name: "贝塔石子" }),
    slot({ index: 2, outcome: "no_match", rarity: { value: 0, name: "TierPlain" }, affixes: 1, locked: true }),
  ];

  it("按结果、品质与名称筛选", () => {
    assert.deepEqual(filterSlots(slots, { outcome: "match" }).map((s) => s.index), [0]);
    assert.deepEqual(filterSlots(slots, { outcome: "unknown" }).map((s) => s.index), [1]);
    assert.deepEqual(filterSlots(slots, { rarity: "TierPlain" }).map((s) => s.index), [1, 2]);
    assert.deepEqual(filterSlots(slots, { text: "石子" }).map((s) => s.index), [1]);
    assert.deepEqual(filterSlots(slots, { text: "typeblade" }).map((s) => s.index), [2]);
    assert.equal(filterSlots(slots, {}).length, 3);
    assert.equal(filterActive({ outcome: "all", rarity: "", text: "  " }), false);
    assert.equal(filterActive({ outcome: "match" }), true);
  });

  it("按锁状态、物品等级、最低强化筛选并按多种键排序", () => {
    const mk = (index, name, level, upgrade, locked) => ({
      index,
      name,
      item: { count: 1, slot_locked: false, instance: { item_level: level, upgrade_level: upgrade, locked, rarity: { value: 1, name: "R" } } },
    });
    const list = [
      mk(0, "丙", 30, 2, true),
      mk(1, "甲", 10, 0, false),
      mk(2, "乙", 20, 5, false),
      { index: 3, name: "石", item: { count: 9, slot_locked: true, definition: { base_rarity: { value: 0, name: "P" } } } },
    ];
    assert.deepEqual(filterSlots(list, { locked: "locked" }).map((s) => s.index), [0, 3]);
    assert.deepEqual(filterSlots(list, { locked: "unlocked" }).map((s) => s.index), [1, 2]);
    assert.deepEqual(filterSlots(list, { minLevel: 15, maxLevel: 25 }).map((s) => s.index), [2]);
    assert.deepEqual(filterSlots(list, { minUpgrade: 1 }).map((s) => s.index), [0, 2]);
    assert.equal(filterActive({ locked: "all" }), false);
    assert.equal(filterActive({ locked: "locked" }), true);
    assert.equal(filterActive({ minLevel: "5" }), true);
    assert.deepEqual(sortSlots(list, "level_desc").map((s) => s.index), [0, 2, 1, 3]);
    assert.deepEqual(sortSlots(list, "level_asc").map((s) => s.index), [1, 2, 0, 3]);
    assert.deepEqual(sortSlots(list, "upgrade_desc").map((s) => s.index), [2, 0, 1, 3]);
    assert.deepEqual(sortSlots(list, "count_desc").map((s) => s.index), [3, 0, 1, 2]);
    assert.deepEqual(sortSlots(list, "index_desc").map((s) => s.index), [3, 2, 1, 0]);
    assert.deepEqual(sortSlots(list, "name_asc").map((s) => s.name), ["乙", "丙", "甲", "石"].sort((a, b) => new Intl.Collator("zh-Hans-CN").compare(a, b)));
  });

  it("品质、名称与锁定", () => {
    assert.equal(slotRarity(slots[0]).name, "TierGrand");
    assert.equal(slotRarity(slots[1]).name, "TierPlain");
    assert.equal(slotName(slots[2]), "TypeBlade");
    assert.equal(slotName({}), "未知物品");
    assert.equal(slotLocked(slots[2]), true);
    assert.equal(slotLocked(slot({ slotLockedFlag: true })), true);
    assert.equal(slotLocked(slots[0]), false);
  });

  it("品质档位按数值排序", () => {
    const tiers = rarityTiers([{ name: "TierGrand", value: 3 }, { name: "TierPlain", value: 0 }]);
    assert.equal(tiers.get("TierPlain"), 0);
    assert.equal(tiers.get("TierGrand"), 1);
  });

  it("观察到的词条容量", () => {
    assert.deepEqual(observedCapacity(slots), { TierGrand: 3, TierPlain: 1 });
  });

  it("按格子序号排进网格", () => {
    const cells = layoutContainer({ kind: "inventory", slot_count: 4 }, [
      slots[0],
      slot({ container: "storage", index: 1 }),
      slot({ index: 3 }),
      slot({ index: 9 }),
    ]);
    assert.equal(cells.length, 4);
    assert.equal(cells[0], slots[0]);
    assert.equal(cells[1], null);
    assert.equal(cells[3].index, 3);
  });
});

describe("规则草稿", () => {
  it("新规则编号不冲突", () => {
    const values = [0, 0, 0.5];
    const random = () => values.shift();
    assert.equal(newRuleId(["r-000000"], random), "r-800000");
    assert.match(newRuleId([]), /^r-[0-9a-f]{6}$/);
  });

  it("草稿转为提交格式", () => {
    const draft = emptyRule("r-abc123");
    draft.filter.level.min = "800";
    draft.filter.level.max = "";
    draft.stats = [
      { stat: "StatA", kind: "", op: "gte", value: "10", value2: "99" },
      { stat: "StatB", kind: "KindPct", op: "between", value: "0.05", value2: "0.2" },
      { stat: "StatC", kind: null, op: "lte", value: "abc" },
    ];
    draft.min_hits = 2;
    const rule = ruleFromDraft(draft);
    assert.deepEqual(rule.filter.level, { min: 800, max: null });
    assert.deepEqual(rule.stats[0], { stat: "StatA", kind: null, op: "gte", value: 10 });
    assert.deepEqual(rule.stats[1], { stat: "StatB", kind: "KindPct", op: "between", value: 0.05, value2: 0.2 });
    assert.equal(rule.stats[2].value, "abc");
    assert.equal(rule.min_hits, 2);
    assert.notEqual(rule.filter.rarities, draft.filter.rarities);
  });

  it("命中数量步进的范围", () => {
    assert.equal(clampHits(5, 3), 3);
    assert.equal(clampHits(-1, 3), 0);
    assert.equal(clampHits(Number.NaN, 3), 0);
  });

  it("词条容量输入", () => {
    assert.deepEqual(capacityFromInputs({ TierPlain: "", TierGrand: " 4 ", TierOdd: "0", TierBig: "33", TierFrac: "1.5" }), {
      capacity: { TierGrand: 4 },
      invalid: ["TierOdd", "TierBig", "TierFrac"],
    });
  });

  it("下拉选项保留目录中没有的已选名称", () => {
    const options = enumOptions([{ name: "StatA", value: 1, label: "力量" }, { name: "StatB", value: 2 }], ["StatGone", "StatA"]);
    assert.deepEqual(options, [
      { name: "StatA", label: "力量" },
      { name: "StatB", label: "StatB" },
      { name: "StatGone", label: "StatGone（目录中没有）" },
    ]);
    assert.equal(labelOf(options, "StatA"), "力量");
    assert.equal(labelOf(options, "Missing"), "Missing");
  });

  it("排序移动", () => {
    assert.deepEqual(moveItem(["a", "b", "c"], 0, 1), ["b", "a", "c"]);
    assert.deepEqual(moveItem(["a", "b", "c"], 2, -1), ["a", "c", "b"]);
    assert.deepEqual(moveItem(["a", "b"], 0, -1), ["a", "b"]);
  });
});

describe("日志查询串", () => {
  it("省略空值并编码", () => {
    assert.equal(logQueryString({}), "");
    assert.equal(
      logQueryString({ category: "rules", query: "保存 规则", before: "2026-12-24T08:00:00.000Z", limit: 50 }),
      "?category=rules&query=%E4%BF%9D%E5%AD%98+%E8%A7%84%E5%88%99&before=2026-12-24T08%3A00%3A00.000Z&limit=50",
    );
  });
});

describe("写操作", () => {
  const snapshot = {
    containers: [
      { kind: "inventory", slots: [{ index: 0, uid_digest: "0123456789abcdef" }, { index: 3 }] },
      { kind: "storage", slots: [] },
    ],
  };

  it("取格子的 uid 摘要", () => {
    assert.deepEqual(writeItem(snapshot, "inventory", 0), {
      container: "inventory",
      index: 0,
      uid_digest: "0123456789abcdef",
    });
    assert.deepEqual(writeItem(snapshot, "inventory", 3), { container: "inventory", index: 3, uid_digest: null });
    assert.equal(writeItem(snapshot, "storage", 0), null);
    assert.equal(writeItem(null, "inventory", 0), null);
  });

  it("锁定计划只含需要执行的命中锁定", () => {
    const slots = [
      { index: 0, planned: true, action: "lock", outcome: "match" },
      { index: 1, planned: false, action: "lock", outcome: "match" },
      { index: 2, planned: true, action: "mark", outcome: "match" },
      { index: 3, planned: false, action: null, outcome: "unknown" },
    ];
    assert.deepEqual(lockPlan(slots).map((s) => s.index), [0]);
    assert.deepEqual(lockPlan(undefined), []);
  });

  it("回执文字", () => {
    const receipt = {
      mode: "apply",
      action: "lock",
      outcome: "failed",
      items: [
        { action: { container: "inventory", index: 0 }, subject: { name: "阿尔法之刃" }, outcome: "ok" },
        { action: { container: "storage", index: 4 }, subject: { asset: "pebble_beta" }, outcome: "rolled_back", error: "读回不一致" },
        { action: { container: "inventory", index: 1 }, subject: {}, outcome: "planned" },
      ],
    };
    assert.equal(receiptTitle(receipt), "应用锁定 3 项 · 失败");
    assert.equal(receiptItemText(receipt.items[0]), "背包第 1 格 阿尔法之刃：已完成");
    assert.equal(
      receiptItemText(receipt.items[1]),
      "仓库第 5 格 pebble_beta：读回不一致，已恢复原值（读回不一致）",
    );
    assert.equal(receiptItemText(receipt.items[2]), "背包第 2 格：将写入");
    assert.equal(plannedCount(receipt), 1);
    assert.equal(itemOutcomeText("skipped"), "已跳过");
    assert.equal(batchOutcomeText("cancelled"), "已取消");
    assert.equal(persistenceText("persisted"), "游戏已开始保存");
    assert.equal(itemOutcomeText("future"), "future");
    assert.equal(
      receiptTitle({ kind: "executor", source: "executor", action: "deposit", mode: "apply", outcome: "ok" }),
      "执行器 · 全部存入（应用）· 成功",
    );
    assert.equal(
      receiptTitle({ kind: "executor", source: "executor", action: "salvage", mode: "test", outcome: "unknown" }),
      "执行器 · 全部分解（测试）· 结果未知（请检查游戏）",
    );
  });

  it("新错误码有固定文案", () => {
    for (const code of ["online_character", "stale_snapshot", "write_failed", "first_apply_single"]) {
      const info = errorFromResponse(400, { error: { code, message: "" } });
      assert.notEqual(errorSummary(info), "");
    }
    const info = errorFromResponse(400, { error: { code: "first_apply_single", message: "x" }, detail: "实际 2 项" });
    assert.match(errorSummary(info), /实际 2 项/);
  });
});

describe("更新与老板键", () => {
  const update = { current: "0.1.0", repository: "owner/name", status: "idle", available: null };

  it("更新状态文字", () => {
    assert.equal(updateStatusText("up_to_date"), "已是最新版本");
    assert.equal(updateStatusText("restarting"), "安装完成，正在重新启动……");
    assert.equal(updateStatusText("other"), "other");
  });

  it("按钮可用性与原因", () => {
    assert.deepEqual(updateActions(update, false), { canCheck: true, canInstall: false, busy: false, reason: "" });
    const offline = updateActions(update, true);
    assert.equal(offline.canCheck, false);
    assert.match(offline.reason, /离线/);
    const unset = updateActions({ ...update, repository: "" }, false);
    assert.equal(unset.canCheck, false);
    assert.match(unset.reason, /未设置更新仓库/);
    const ready = updateActions({ ...update, status: "available", available: { version: "0.2.0" } }, false);
    assert.equal(ready.canInstall, true);
    const busy = updateActions({ ...update, status: "downloading", available: { version: "0.2.0" } }, false);
    assert.deepEqual([busy.canCheck, busy.canInstall, busy.busy], [false, false, true]);
    assert.equal(updateActions(null, false).canInstall, false);
  });

  it("仓库名预检", () => {
    for (const ok of ["", "owner/name", "a/b", "my-org/repo.name_1", `${"a".repeat(39)}/x`]) {
      assert.equal(repositoryValid(ok), true, ok);
    }
    for (const bad of ["owner", "a/b/c", "-owner/x", "owner-/x", "own_er/x", "owner/..", "owner/.", "https://github.com/a/b", `${"a".repeat(40)}/x`, "a/"]) {
      assert.equal(repositoryValid(bad), false, bad);
    }
  });

  it("托盘与老板键状态说明", () => {
    assert.deepEqual(shellLines({ window: false }), ["无窗口模式：不创建托盘，不注册老板键。"]);
    assert.deepEqual(shellLines({ window: true, tray: true, hotkey: null }), ["托盘图标已创建。", "未设置老板键。"]);
    assert.deepEqual(shellLines({ window: true, tray: true, hotkey: "Ctrl+Alt+D", hotkey_registered: true }), [
      "托盘图标已创建。",
      "老板键 Ctrl+Alt+D 已生效。",
    ]);
    const failed = shellLines({ window: true, tray: false, tray_error: "无法创建", hotkey: "Ctrl+Alt+D", hotkey_registered: false, hotkey_error: "已被其他程序占用" });
    assert.match(failed[0], /无法创建/);
    assert.match(failed[1], /未生效：已被其他程序占用/);
  });

  it("组合键录制结果", () => {
    assert.match(captureText({ hotkey: "Ctrl+Alt+K" }), /已录制 Ctrl\+Alt\+K/);
    assert.equal(captureText({ hotkey: null, reason: "cancelled" }), "已取消录制。");
    assert.match(captureText({ hotkey: null, reason: "timeout" }), /10 秒内/);
  });

  it("no_update 有固定文案", () => {
    const info = errorFromResponse(409, { error: { code: "no_update", message: "" }, detail: "请先检查更新" });
    assert.match(errorSummary(info), /请先检查更新/);
    assert.equal(errorFromResponse(409, {}).code, "http_409");
    assert.equal(errorFromResponse(409, { error: { code: "no_update" } }).message, "没有可安装的更新。");
  });
});

describe("M10a 非装备品类、图标与运行时配色", () => {
  it("按细分类筛选并回退物品类型", () => {
    const slots = [
      { category: "rune", outcome: "match", item: { definition: { item_type: { name: "Rune" } } } },
      { outcome: "no_match", item: { definition: { item_type: { name: "Gem" } } } },
      { category: "chest", outcome: "no_match", item: { definition: { item_type: { name: "Consumable" } } } },
    ];
    assert.equal(slotCategory(slots[0]), "rune");
    assert.equal(slotCategory(slots[1]), "gem");
    assert.equal(slotCategory(slots[2]), "chest");
    assert.equal(categoryText("rein"), "缰绳");
    assert.equal(filterActive({ outcome: "all", rarity: "", category: "chest", text: "" }), true);
    assert.deepEqual(
      filterSlots(slots, { outcome: "all", rarity: "", category: "chest", text: "" }),
      [slots[2]],
    );
  });

  it("图标资源名校验与占位首字", () => {
    assert.equal(isValidIconAsset("FakeBlade_01"), true);
    assert.equal(isValidIconAsset("../secret"), false);
    assert.equal(isValidIconAsset(".hidden"), false);
    assert.equal(isValidIconAsset("a/b"), false);
    assert.equal(iconFallbackText({ name: "虚构符文" }), "虚");
  });

  it("运行时品质配色严格校验 #rrggbb", () => {
    const css = buildRarityThemeCss({
      enums: { rarity: [{ name: "Common", value: 0 }, { name: "Rare", value: 2 }] },
      rarity_colors: { Common: "#AABBCC", Rare: "javascript:bad", BlackMist: "#112233" },
    });
    assert.match(css, /--tier-0: #aabbcc;/);
    assert.doesNotMatch(css, /javascript/);
    assert.match(css, /--black-mist: #112233;/);
    assert.equal(buildRarityThemeCss({ enums: { rarity: [] }, rarity_colors: {} }), "");
  });
});

describe("角色页与装备归属（M11a）", () => {
  it("装备归属文本与草稿往返", () => {
    assert.equal(equipOwnerText("character"), "角色装备");
    assert.equal(equipOwnerText("minion"), "仆从装备");
    assert.equal(equipOwnerText(null), "不限");
    const rule = emptyRule("r-abc123");
    assert.equal(rule.filter.equip_owner, null);
    rule.filter.equip_owner = "minion";
    const submitted = ruleFromDraft(rule);
    assert.equal(submitted.filter.equip_owner, "minion");
    assert.equal(ruleFromDraft(emptyRule("r-000001")).filter.equip_owner, null);
    const old = draftFromRule({ ...rule, filter: { ...rule.filter } });
    assert.equal(old.filter.equip_owner, "minion");
    delete old.filter.equip_owner;
    assert.equal(draftFromRule(old).filter.equip_owner, null);
  });

  it("槽位中文名与参考战力格式化", () => {
    assert.equal(equipSlotText("Ring1"), "戒指 1");
    assert.equal(equipSlotText("Ring2"), "戒指 2");
    assert.equal(equipSlotText("Minion"), "仆从装备");
    assert.equal(equipSlotText("Unknown"), "Unknown");
    assert.equal(formatPower(12.345), "12.35");
    assert.equal(formatPower(Number.NaN), "—");
    assert.equal(powerDeltaText(3.456), "+3.46");
    assert.equal(powerDeltaText(-1.2), "-1.2");
    assert.equal(powerDeltaText(0), "±0");
    assert.equal(
      powerScoreText({ offense: 10, defense: 20, total: 30, counted: 2, uncounted: 1 }),
      "合计 30（进攻 10，防御 20；未计入 1 条）",
    );
    assert.equal(powerScoreText(null), "—");
  });
});
