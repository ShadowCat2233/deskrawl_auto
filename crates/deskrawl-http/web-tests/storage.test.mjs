// 前端仓库页纯函数测试（M11b-3）。运行：node --test crates/deskrawl-http/web-tests/

import assert from "node:assert/strict";
import { describe, it } from "node:test";

import {
  STORAGE_ZONE_CATEGORIES,
  pauseReasonText,
  receiptTitle,
  transferDirectionText,
  transferOutcomeText,
  transferPlanSummary,
  transferSourceKind,
  warehouseContainerSlots,
  zoneCategoryForItemType,
  zoneCategoryText,
  zoneSelectOptions,
} from "../web/assets/logic.js";

describe("仓库分区类别与方向", () => {
  it("物品类型映射到分区类别并与后端 SlotCategory 一致", () => {
    assert.equal(zoneCategoryForItemType(1), "material");
    assert.equal(zoneCategoryForItemType(2), "consumable");
    assert.equal(zoneCategoryForItemType(3), "equipment");
    assert.equal(zoneCategoryForItemType(4), "equipment");
    assert.equal(zoneCategoryForItemType(5), "rune");
    assert.equal(zoneCategoryForItemType(6), "gem");
    assert.equal(zoneCategoryForItemType(7), "commodity");
    assert.equal(zoneCategoryForItemType(99), null);
    assert.equal(STORAGE_ZONE_CATEGORIES.length, 6);
    assert.equal(zoneCategoryText("gem"), "宝石");
  });

  it("方向文案与源容器映射", () => {
    assert.equal(transferSourceKind("deposit"), "inventory");
    assert.equal(transferSourceKind("withdraw"), "storage");
    assert.equal(transferSourceKind("reshelve"), "storage");
    assert.match(transferDirectionText("deposit"), /背包 → 仓库/);
    assert.match(transferDirectionText("withdraw"), /仓库 → 背包/);
  });
});

describe("分区下拉选项", () => {
  it("未解锁页禁选并标明锁定，已解锁页显示空闲数", () => {
    const options = zoneSelectOptions([
      { index: 0, unlocked: true, used: 20, free: 30 },
      { index: 1, unlocked: false, used: 0, free: 0 },
    ]);
    assert.equal(options[0].value, "0");
    assert.equal(options[0].disabled, false);
    assert.match(options[0].label, /空闲 30 \/ 50/);
    assert.equal(options[1].disabled, true);
    assert.match(options[1].label, /未解锁/);
  });
});

describe("warehouseContainerSlots", () => {
  const snapshot = {
    containers: [
      { kind: "storage", available: true, slot_count: 400, slots: [
        { index: 60, count: 4, slot_locked: false, item: { asset: "gem_amber", item_type: 6, max_stack: 99 }, instance: { state: "none" } },
        { index: 3, count: 1, slot_locked: false, instance: { state: "present", locked: true }, item: { asset: "blade_alpha", item_type: 3, max_stack: 1 } },
      ] },
    ],
  };

  it("合并预览显示名、锁定状态、分区类别与页号并按下标排序", () => {
    const previewSlots = [
      { container: "storage", index: 60, name: "琥珀宝石" },
      { container: "storage", index: 3, name: "阿尔法之刃" },
    ];
    const slots = warehouseContainerSlots(snapshot, previewSlots, "storage");
    assert.deepEqual(slots.map((s) => s.index), [3, 60]);
    assert.equal(slots[0].name, "阿尔法之刃");
    assert.equal(slots[0].locked, true);
    assert.equal(slots[0].category, "equipment");
    assert.equal(slots[1].name, "琥珀宝石");
    assert.equal(slots[1].categoryText, "宝石");
    assert.equal(slots[1].page, 1);
  });

  it("自定义 pageSize 计算页号；容器不可读时返回空", () => {
    const slots = warehouseContainerSlots(snapshot, [], "storage", 50);
    assert.equal(slots[1].page, 1);
    assert.deepEqual(warehouseContainerSlots(snapshot, [], "inventory"), []);
    assert.deepEqual(warehouseContainerSlots(null, [], "storage"), []);
  });
});

describe("计划摘要与回执标题", () => {
  it("统计合并、占位、剩余件数与涉及页号", () => {
    const summary = transferPlanSummary({
      moves: [
        { from: 3, to: 50, count: 5, page: 1, merge: true },
        { from: 3, to: 51, count: 2, page: 1, merge: false },
        { from: 4, to: 100, count: 1, page: 2, merge: false },
      ],
      leftovers: [{ from: 3, count: 4, reason: "target_page_full" }],
      moved_count: 8,
    });
    assert.deepEqual(summary, {
      steps: 3,
      movedCount: 8,
      leftoverCount: 4,
      leftoverStacks: 1,
      mergeSteps: 1,
      placeSteps: 2,
      pages: [1, 2],
    });
    assert.equal(transferPlanSummary(null).steps, 0);
  });

  it("搬运回执标题与暂停原因文案", () => {
    const title = receiptTitle({
      kind: "storage_transfer",
      direction: "deposit",
      moved_count: 5,
      outcome: "paused",
    });
    assert.match(title, /^仓库搬运 · 存入仓库/);
    assert.match(title, /已搬 5 件/);
    assert.equal(transferOutcomeText("unknown"), "结果未知（请检查游戏）");
    assert.match(pauseReasonText("readback_mismatch"), /停止后续步骤/);
    assert.equal(pauseReasonText(null), "");
  });
});
