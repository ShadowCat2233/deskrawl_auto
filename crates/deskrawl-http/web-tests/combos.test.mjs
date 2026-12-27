// 词条组合前端纯逻辑测试。运行：node --test crates/deskrawl-http/web-tests/

import assert from "node:assert/strict";
import { describe, it } from "node:test";

import {
  assetsForEquipSlot,
  buildTargetsFromText,
  comboSummaryText,
  draftFromCombo,
  draftToDraftPayload,
  draftToSavePayload,
  emptyComboDraft,
  groupKeyOf,
  lockTargetsFromPreview,
} from "../web/assets/combos-logic.js";

describe("词条组合草稿与保存负载", () => {
  it("draftToSavePayload 规范化字段、默认值与 asset 空串转 null", () => {
    const draft = {
      group: { equip_slot: "Weapon", asset: "  " },
      combo: {
        name: "  双手暴击  ",
        main: [{ stat: "Crit", kind: "", op: "gte", value: "15" }],
        sub: [{ stat: "Atk", kind: null, op: "between", value: 1, value2: 5 }],
        sub_min_hits: 1,
        pool: [{ stat: "Hp", kind: "Flat", op: "lte", value: 100, value2: 999 }],
        pool_min_hits: 0,
      },
    };
    const res = draftToSavePayload(draft);
    assert.equal(res.ok, true);
    assert.deepEqual(res.group, { equip_slot: "Weapon", asset: null });
    assert.equal(res.combo.name, "双手暴击");
    assert.equal(res.combo.main[0].value, 15);
    assert.equal(res.combo.main[0].kind, null);
    assert.equal(res.combo.sub_min_hits, 1);
    // 非 between 条件不携带 value2
    assert.equal("value2" in res.combo.pool[0], false);
    // 新建默认不输出空 id
    assert.equal("id" in res.combo, false);
  });

  it("draftFromCombo 回填已有组合并在 includeId 时保留 id", () => {
    const combo = {
      id: "combo-3",
      name: "已有",
      enabled: false,
      action: "mark",
      rarities: ["Rare"],
      main: [],
      sub: [{ stat: "Atk", kind: null, op: "gte", value: 3 }],
      sub_min_hits: 0,
      pool: [],
      pool_min_hits: 0,
    };
    const draft = draftFromCombo({ equip_slot: "Ring", asset: "ring_x" }, combo);
    assert.equal(draft.group.asset, "ring_x");
    assert.equal(draft.combo.enabled, false);
    const payload = draftToSavePayload(draft);
    assert.equal(payload.ok, true);
    assert.equal(payload.combo.id, "combo-3");
    assert.equal(payload.combo.action, "mark");

    const draftPreview = draftToDraftPayload(draft);
    assert.equal(draftPreview.ok, true);
    assert.equal("id" in draftPreview.combo, false);
  });

  it("拒绝非法门槛、空名称与 between 上下限错误", () => {
    const bad1 = emptyComboDraft("");
    bad1.group?.equip_slot;
    const r1 = draftToSavePayload({ group: { equip_slot: "Weapon", asset: null }, combo: bad1 });
    assert.equal(r1.ok, false);

    const bad2 = {
      group: { equip_slot: "Weapon", asset: null },
      combo: {
        name: "测试",
        sub: [{ stat: "A", kind: null, op: "gte", value: 1 }],
        sub_min_hits: 2,
      },
    };
    assert.equal(draftToSavePayload(bad2).ok, false);

    const bad3 = {
      group: { equip_slot: "Weapon", asset: null },
      combo: {
        name: "测试",
        main: [{ stat: "A", kind: null, op: "between", value: 10, value2: 2 }],
      },
    };
    const r3 = draftToSavePayload(bad3);
    assert.equal(r3.ok, false);
    assert.match(r3.error, /区间上限/);
  });
});

describe("目标解析、分组键与摘要", () => {
  it("buildTargetsFromText 支持多分隔符、去重与 * 通用记号", () => {
    const r = buildTargetsFromText("Weapon", "sword_a\nsword_b, sword_a、*\n");
    assert.equal(r.ok, true);
    assert.deepEqual(r.targets, [
      { equip_slot: "Weapon", asset: "sword_a" },
      { equip_slot: "Weapon", asset: "sword_b" },
      { equip_slot: "Weapon", asset: null },
    ]);
    assert.equal(buildTargetsFromText("Weapon", "  \n ").ok, false);
    assert.equal(groupKeyOf(r.targets[0]), "Weapon::sword_a");
    assert.equal(groupKeyOf(r.targets[2]), "Weapon::");
  });

  it("comboSummaryText 准确描述三池门槛", () => {
    const s = comboSummaryText(
      {
        main: [{ stat: "Atk", op: "gte", value: 10 }],
        sub: [{ stat: "Crit", op: "gte", value: 5 }],
        sub_min_hits: 0,
        pool: [{ stat: "Hp", op: "gte", value: 100 }],
        pool_min_hits: 1,
      },
      (n) => `名-${n}`,
    );
    assert.match(s, /主全中 1 条（名-Atk ≥ 10）/);
    assert.match(s, /副不限/);
    assert.match(s, /随机至少 1\/1 条/);
  });

  it("assetsForEquipSlot 按枚举数值过滤部位并去重排序", () => {
    const catalog = { enums: { EquipSlot: [{ name: "Weapon", value: 1 }, { name: "Ring", value: 8 }] } };
    const wrapped = {
      snapshot: {
        containers: [
          {
            slots: [
              { item: { equip_slot: 1, asset: "b_sword" } },
              { item: { equip_slot: 1, asset: "a_sword" } },
              { item: { equip_slot: 1, asset: "b_sword" } },
              { item: { equip_slot: 8, asset: "ring1" } },
            ],
          },
        ],
      },
    };
    assert.deepEqual(assetsForEquipSlot(wrapped, "Weapon", catalog), ["a_sword", "b_sword"]);
  });
});

describe("锁定命中项收集", () => {
  it("仅收 action=lock、match 且未锁定的项，跨组合去重并限制批量", () => {
    const combos = [
      {
        id: "a",
        valid: true,
        action: "lock",
        items: [
          { container: "inventory", index: 0, uid_digest: "d0", verdict: "match", locked: false },
          { container: "inventory", index: 1, uid_digest: "d1", verdict: "match", locked: true },
          { container: "inventory", index: 2, uid_digest: "d2", verdict: "unknown", locked: false },
        ],
      },
      {
        id: "b",
        valid: true,
        action: "lock",
        items: [
          { container: "inventory", index: 0, uid_digest: "d0", verdict: "match", locked: false },
          { container: "storage", index: 3, uid_digest: null, verdict: "match", locked: false },
        ],
      },
      {
        id: "c",
        valid: true,
        action: "mark",
        items: [{ container: "inventory", index: 9, uid_digest: "d9", verdict: "match", locked: false }],
      },
    ];
    const all = lockTargetsFromPreview(combos, null);
    assert.equal(all.items.length, 2);
    assert.equal(all.totalFound, 2);
    assert.equal(all.truncated, 0);
    assert.equal(all.items[1].uid_digest, null);

    const onlyB = lockTargetsFromPreview(combos, ["b"]);
    assert.equal(onlyB.items.length, 2);
    assert.equal(onlyB.items[1].container, "storage");

    // 上限截断测试
    const manyItems = Array.from({ length: 55 }, (_, i) => ({
      container: "inventory",
      index: i,
      uid_digest: null,
      verdict: "match",
      locked: false,
    }));
    const capped = lockTargetsFromPreview([{ id: "m", valid: true, action: "lock", items: manyItems }], null, 50);
    assert.equal(capped.items.length, 50);
    assert.equal(capped.totalFound, 55);
    assert.equal(capped.truncated, 5);
  });
});
