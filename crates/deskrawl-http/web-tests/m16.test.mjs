import test from "node:test";
import assert from "node:assert/strict";
import {
  M16_SWITCH_LABELS,
  gemCraftCanSubmit,
  gemRecipeOptions,
  merchantRunCanSubmit,
  presetDraftFromConfig,
  presetSelectOptions,
  removePreset,
  skillApplyCanSubmit,
  upsertPreset,
  validatePresetDraft,
} from "../web/assets/m16-logic.js";

test("gemRecipeOptions 排序去重并展示材料与金币", () => {
  const opts = gemRecipeOptions([
    { output_asset: "GemRuby2", gold_cost: 300, ingredients: [{ asset: "GemRuby1", amount: 10 }] },
    { output_asset: "GemDiamond2", gold_cost: 300, ingredients: [{ asset: "GemDiamond1", amount: 10 }] },
    { output_asset: "GemRuby2", gold_cost: 300, ingredients: [{ asset: "GemRuby1", amount: 10 }] },
  ]);
  assert.equal(opts.length, 2);
  assert.equal(opts[0].value, "GemDiamond2");
  assert.match(opts[1].label, /GemRuby1×10 \/ 300 金/);
});

test("gemCraftCanSubmit 开关、pending、次数与计划门控", () => {
  const base = {
    enabled: true,
    pending: null,
    plan: { executable: true, times: 2 },
  };
  const good = gemCraftCanSubmit({ overview: base, selectedOutput: "GemRuby2", times: 2, confirmChecked: true });
  assert.equal(good.ok, true);

  assert.equal(gemCraftCanSubmit({ overview: { ...base, enabled: false }, selectedOutput: "GemRuby2", times: 1, confirmChecked: true }).ok, false);
  assert.equal(gemCraftCanSubmit({ overview: { ...base, pending: { intent_id: "x" } }, selectedOutput: "GemRuby2", times: 1, confirmChecked: true }).ok, false);
  assert.equal(gemCraftCanSubmit({ overview: base, selectedOutput: "GemRuby2", times: 0, confirmChecked: true }).ok, false);
  assert.equal(gemCraftCanSubmit({ overview: base, selectedOutput: "GemRuby2", times: 11, confirmChecked: true }).ok, false);
  assert.equal(gemCraftCanSubmit({ overview: base, selectedOutput: "GemRuby2", times: 1, confirmChecked: false }).ok, false);
  assert.equal(gemCraftCanSubmit({ overview: { ...base, plan: { executable: false, reason: "insufficient_material" } }, selectedOutput: "GemRuby2", times: 1, confirmChecked: true }).ok, false);
});

test("presetDraft 与校验/upsert/remove 边界", () => {
  const empty = presetDraftFromConfig(null);
  assert.deepEqual(empty.slots, ["", "", "", ""]);
  assert.equal(validatePresetDraft(empty, []).ok, false);

  const existing = [{ name: "A", min_player_level: 1, slots: ["X", "", "", ""] }];
  // 重名冲突（非原名编辑）
  assert.equal(validatePresetDraft({ name: "A", min_player_level: 2, slots: ["Y", "", "", ""] }, existing, null).ok, false);
  // 同名原位编辑允许
  assert.equal(validatePresetDraft({ name: "A", min_player_level: 2, slots: ["Y", "", "", ""] }, existing, "A").ok, true);
  // 两个非空槽重复技能拒绝
  assert.equal(validatePresetDraft({ name: "B", min_player_level: 2, slots: ["Y", "Y", "", ""] }, existing, null).ok, false);
  // 空串（保持当前不变）不视为重复
  assert.equal(validatePresetDraft({ name: "B", min_player_level: 2, slots: ["Y", "", "", ""] }, existing, null).ok, true);

  const next = upsertPreset(existing, { name: "B", min_player_level: 10, slots: ["Z", "", "", ""] });
  assert.equal(next.length, 2);
  assert.equal(next[1].slots.length, 4);
  const renamed = upsertPreset(next, { name: "B2", min_player_level: 12, slots: ["Z", "", "", ""] }, "B");
  assert.equal(renamed.length, 2);
  assert.equal(renamed[1].name, "B2");
  assert.equal(removePreset(renamed, "B2").length, 1);
});

test("skillApplyCanSubmit 与预设选项/标签", () => {
  assert.equal(Object.keys(M16_SWITCH_LABELS).length, 5);
  assert.equal(presetSelectOptions([{ name: "A", min_player_level: 5 }]).length, 2);

  const overview = {
    settings: { skill_preset_enabled: true, skill_presets: [{ name: "A", min_player_level: 5, slots: ["X", "", "", ""] }] },
    book_ready: true,
    slots_ready: true,
    plan: { status: "planned" },
  };
  assert.equal(skillApplyCanSubmit({ overview, selectedPresetName: "A", confirmChecked: true }).ok, true);
  assert.equal(skillApplyCanSubmit({ overview, selectedPresetName: "不存在", confirmChecked: true }).ok, false);
  assert.equal(skillApplyCanSubmit({ overview: { ...overview, book_ready: false }, confirmChecked: true }).ok, false);
  assert.equal(skillApplyCanSubmit({ overview: { ...overview, plan: { status: "no_executable_preset" } }, confirmChecked: true }).ok, false);
});

test("merchantRunCanSubmit 开关、pending、预算参数与报价门控", () => {
  const base = {
    enabled: true,
    pending: null,
    quotes: [{ base_item_id: "ItemA", slot: "Head", price: 300 }],
  };
  assert.equal(merchantRunCanSubmit({ overview: base, confirmChecked: true, maxCount: 3, maxUnitPrice: 1000 }).ok, true);
  assert.equal(merchantRunCanSubmit({ overview: { ...base, enabled: false }, confirmChecked: true, maxCount: 1, maxUnitPrice: 1000 }).ok, false);
  assert.equal(merchantRunCanSubmit({ overview: { ...base, pending: { intent_id: "p" } }, confirmChecked: true, maxCount: 1, maxUnitPrice: 1000 }).ok, false);
  assert.equal(merchantRunCanSubmit({ overview: base, confirmChecked: true, maxCount: 0, maxUnitPrice: 1000 }).ok, false);
  assert.equal(merchantRunCanSubmit({ overview: base, confirmChecked: true, maxCount: 21, maxUnitPrice: 1000 }).ok, false);
  assert.equal(merchantRunCanSubmit({ overview: base, confirmChecked: true, maxCount: 1, maxUnitPrice: 200 }).ok, false);
  assert.equal(merchantRunCanSubmit({ overview: { ...base, quotes: [] }, confirmChecked: true, maxCount: 1, maxUnitPrice: 1000 }).ok, false);
});
