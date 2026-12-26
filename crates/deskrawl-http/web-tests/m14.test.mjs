// 前端 M14 纯逻辑测试（M14a / M14b）。运行：node --test crates/deskrawl-http/web-tests/

import assert from "node:assert/strict";
import { describe, it } from "node:test";

import {
  AUCTION_CATEGORY_OPTIONS,
  M14_RISK_TEXT,
  canSubmitManualPreview,
  manualPreviewCounts,
  manualSelectionPayload,
  m14SwitchPatchValid,
  merchantPlanSummary,
  newlyEnabledM14Switches,
  parseIntClamped,
  parseKeyList,
} from "../web/assets/m14-logic.js";

describe("M14 风险文案与开关门禁", () => {
  it("风险文案严格包含规范强制句子", () => {
    assert.match(M14_RISK_TEXT, /合成概率失败会消耗材料，且产出不保留强化、词条与孔位/);
    assert.match(M14_RISK_TEXT, /每次真实写入前会自动完整备份存档目录/);
  });

  it("七类类别固定为 7 项且包含七类键名", () => {
    assert.equal(AUCTION_CATEGORY_OPTIONS.length, 7);
    assert.deepEqual(
      AUCTION_CATEGORY_OPTIONS.map((o) => o.value).sort(),
      [
        "black_mist_equipment",
        "divine_equipment",
        "gold_bar",
        "legendary_rein",
        "magnificent_rune",
        "reveal_stone",
        "rune_set",
      ].sort(),
    );
  });

  it("false→true 的风险开关必须 confirmRisk，普通非开关字段不强制", () => {
    const old = { gem_cube_enabled: false, rune_cube_enabled: true };
    const patch = { gem_cube_enabled: true, rune_cube_enabled: true };
    assert.deepEqual(newlyEnabledM14Switches(old, patch), ["宝石合成"]);
    assert.equal(m14SwitchPatchValid(old, patch, false).ok, false);
    assert.equal(m14SwitchPatchValid(old, patch, true).ok, true);

    assert.equal(m14SwitchPatchValid(old, { talent_max_points: 60 }, false).ok, true);
    assert.equal(m14SwitchPatchValid(old, { talent_max_points: 0 }, true).ok, false);
    assert.equal(m14SwitchPatchValid(old, { talent_max_points: 71 }, true).ok, false);
    assert.equal(m14SwitchPatchValid(old, { talent_max_points: 70 }, true).ok, true);
  });

  it("Steam 自动出售依赖上传开启；关闭上传联动允许", () => {
    const old = { auction_upload_enabled: false, steam_auto_sell_enabled: false };
    assert.equal(
      m14SwitchPatchValid(old, { steam_auto_sell_enabled: true }, true).ok,
      false,
    );
    assert.equal(
      m14SwitchPatchValid(old, { steam_auto_sell_enabled: true, auction_upload_enabled: true }, true).ok,
      true,
    );
    const old2 = { auction_upload_enabled: true, steam_auto_sell_enabled: true };
    assert.equal(m14SwitchPatchValid(old2, { auction_upload_enabled: false }, false).ok, true);
  });
});

describe("手动上架预览与请求构造", () => {
  const base = {
    preview_id: "prev-1",
    cancelled: false,
    created_at_ms: 1000,
    expires_at_ms: 61_000,
    items: [
      { slot_index: 0, container: "inventory", uid: "u0", eligible: true },
      { slot_index: 0, container: "storage", uid: "s0", eligible: false, need_retrieve_from_storage: true },
      { slot_index: 2, container: "inventory", uid: "u2", eligible: false, reason: "worn" },
    ],
    consumed_uids: [],
  };

  it("统计与有效期/取消门禁", () => {
    assert.deepEqual(manualPreviewCounts(base), {
      total: 3,
      eligible: 1,
      storage_need_retrieve: 1,
      blocked: 1,
      consumed: 0,
    });
    assert.equal(canSubmitManualPreview(base, 30_000).ok, true);
    assert.equal(canSubmitManualPreview(base, 61_000).ok, false);
    assert.equal(canSubmitManualPreview({ ...base, cancelled: true }, 10_000).ok, false);
    assert.equal(
      canSubmitManualPreview(
        {
          ...base,
          items: [{ slot_index: 0, container: "storage", eligible: false, need_retrieve_from_storage: true }],
        },
        10_000,
      ).ok,
      false,
    );
  });

  it("请求构造区分背包与仓库，also_sell_steam 严格布尔", () => {
    const p = manualSelectionPayload(
      [
        { container: "inventory", index: 2 },
        { container: "storage", index: 5 },
      ],
      true,
    );
    assert.deepEqual(p, {
      slots: [
        { container: "inventory", index: 2 },
        { container: "storage", index: 5 },
      ],
      also_sell_steam: true,
    });
    assert.equal(manualSelectionPayload([], "yes").also_sell_steam, false);
  });
});

describe("商人规划摘要与输入解析", () => {
  it("商人摘要显式标注 plan_only 只读规划", () => {
    const s = merchantPlanSummary({
      execution_mode: "plan_only",
      status: "ok",
      batches: [{ buy_count: 10 }],
      total_spent: 1000,
      estimated_remaining_shards: 1500,
      reasons: ["原因A"],
    });
    assert.match(s, /只读规划/);
    assert.match(s, /状态 ok/);
  });

  it("key 列表与整数夹取解析", () => {
    assert.deepEqual(parseKeyList(" a, b， c\n d "), ["a", "b", "c", "d"]);
    assert.equal(parseIntClamped("80", 1, 70, 70), 70);
    assert.equal(parseIntClamped("abc", 1, 70, 55), 55);
  });
});
