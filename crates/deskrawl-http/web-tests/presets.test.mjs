import assert from "node:assert/strict";
import { describe, it } from "node:test";

import {
  MANAGED_PRESETS,
  RULE_TEMPLATES,
  buildRuleFromTemplate,
  buildStarterRules,
  existingTemplateIds,
} from "../web/assets/presets.js";

const SAMPLE_CATALOG = {
  enums: {
    rarity: [
      { name: "Common", value: 0 },
      { name: "Rare", value: 2 },
      { name: "Legendary", value: 3 },
      { name: "Divine", value: 4 },
      { name: "BlackMist", value: 5 },
    ],
    item_type: [
      { name: "Equipment", value: 3 },
      { name: "Gem", value: 6 },
      { name: "Rune", value: 7 },
    ],
    equip_slot: [
      { name: "Weapon", value: 1 },
      { name: "Minion", value: 13 },
    ],
    stat: [
      { name: "CritChance", value: 10 },
      { name: "WeaponSpeed", value: 21 },
    ],
  },
};

describe("新手规则模板与托管预设", () => {
  it("buildRuleFromTemplate 按目录动态生成合法规则结构", () => {
    const leg = buildRuleFromTemplate("tpl-keep-legendary-up", SAMPLE_CATALOG);
    assert.equal(leg.action, "lock");
    assert.deepEqual(leg.filter.containers, ["inventory", "storage"]);
    assert.deepEqual(leg.filter.rarities, ["Legendary", "Divine", "BlackMist"]);
    assert.deepEqual(leg.filter.item_types, ["Equipment"]);
    assert.deepEqual(leg.filter.level, { min: null, max: null });

    const crit = buildRuleFromTemplate("tpl-keep-crit-speed", SAMPLE_CATALOG);
    assert.equal(crit.min_hits, 1);
    assert.deepEqual(
      crit.stats.map((s) => s.stat),
      ["CritChance", "WeaponSpeed"],
    );
  });

  it("目录缺失对应词条或类型时安全跳过模板", () => {
    const minimal = {
      enums: {
        rarity: [{ name: "Common", value: 0 }],
        item_type: [{ name: "Consumable", value: 1 }],
        equip_slot: [{ name: "Weapon", value: 1 }],
        stat: [{ name: "Armor", value: 1 }],
      },
    };
    assert.equal(buildRuleFromTemplate("tpl-keep-legendary-up", minimal), null);
    assert.equal(buildRuleFromTemplate("tpl-keep-gems-runes", minimal), null);
    assert.equal(buildRuleFromTemplate("tpl-keep-minion", minimal), null);
    assert.equal(buildRuleFromTemplate("tpl-keep-crit-speed", minimal), null);
    assert.equal(buildRuleFromTemplate("tpl-keep-ancient", minimal), null);
  });

  it("buildStarterRules 跳过已存在模板 ID 且只含 starter 项", () => {
    const first = buildStarterRules(SAMPLE_CATALOG, []);
    const starterIds = RULE_TEMPLATES.filter((t) => t.starter).map((t) => t.id);
    assert.deepEqual(
      first.map((r) => r.id),
      starterIds,
    );
    const second = buildStarterRules(SAMPLE_CATALOG, [starterIds[0]]);
    assert.equal(second.length, starterIds.length - 1);
    assert.equal(existingTemplateIds({ rules: first }).size, first.length);
  });

  it("MANAGED_PRESETS 默认首项安全且不开启高风险自动执行", () => {
    assert.equal(MANAGED_PRESETS.length, 3);
    assert.equal(MANAGED_PRESETS[0].risky, false);
    assert.equal(MANAGED_PRESETS[0].settings.auto_execute, false);
    assert.equal(MANAGED_PRESETS[0].settings.action, "deposit");
  });
});

it("目录不可用时禁止生成无条件模板", () => {
  for (const catalog of [null, undefined, {}, { enums: {} }, { enums: { item_type: [], rarity: [] } }]) {
    assert.deepEqual(buildStarterRules(catalog), []);
    for (const tpl of RULE_TEMPLATES) assert.equal(tpl.build(catalog), null);
  }
});

it("缺少必要枚举时跳过对应模板，保留其余有效模板", () => {
  for (const [key, ids] of Object.entries({
    rarity: ["legendary-up", "crit-speed"],
    item_type: ["legendary-up", "crit-speed", "ancient", "minion", "gems-runes"],
    equip_slot: ["minion"],
    stat: ["crit-speed"],
  })) {
    const catalog = { enums: { ...SAMPLE_CATALOG.enums, [key]: [] } };
    for (const id of ids) assert.equal(buildRuleFromTemplate("tpl-keep-" + id, catalog), null);
    if (key !== "item_type") assert.ok(buildStarterRules(catalog).length > 0);
  }
});
