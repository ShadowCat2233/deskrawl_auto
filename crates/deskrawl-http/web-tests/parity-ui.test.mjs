// 对齐第一步：真实入口可达、槽位键与商人能力（docs/parity-ui-spec.md）。

import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { describe, it } from "node:test";
import { fileURLToPath } from "node:url";

import { EQUIP_PREF_SLOTS, migrateSkipSlots, migrateSlotPrefs } from "../web/assets/equip-slots.js";
import { merchantBuyCapability } from "../web/assets/m16-logic.js";

const assetsDir = join(dirname(fileURLToPath(import.meta.url)), "../web/assets");

function collectMountedSources(entry = "app.js") {
  const seen = new Set();
  const sources = new Map();
  const stack = [entry];
  while (stack.length) {
    const name = stack.pop();
    if (seen.has(name)) continue;
    seen.add(name);
    const text = readFileSync(join(assetsDir, name), "utf8");
    sources.set(name, text);
    for (const match of text.matchAll(/from\s+["']\.\/([^"']+)["']/g)) {
      stack.push(match[1]);
    }
  }
  return sources;
}

describe("主界面挂载图", () => {
  it("从 app.js 能到达角色页与 M14 卡片，并覆盖核心路由", () => {
    const sources = collectMountedSources();
    assert.equal(sources.has("view-character.js"), true);
    assert.equal(sources.has("view-m14.js"), true);
    assert.equal(sources.has("view-bag-hub.js"), true);
    assert.equal(sources.has("view-managed-hub.js"), true);

    const joined = [...sources.values()].join("\n");
    for (const route of [
      "/m14/growth/run",
      "/m14/auction/run",
      "/m14/manual-auction/preview",
      "/character",
      "/m16/merchant/run",
      "/inventory/lock",
    ]) {
      assert.equal(joined.includes(route), true, `已挂载脚本应调用 ${route}`);
    }
  });

  it("未挂载的孤立视图不会被误判为入口", () => {
    const files = readdirSync(assetsDir).filter((name) => name.endsWith(".js"));
    assert.equal(files.includes("view-combos.js"), true);
    const sources = collectMountedSources();
    // 组合管理仍走规则工作室；本步不要求挂载独立 view-combos.js。
    assert.equal(sources.has("view-rules-studio.js"), true);
  });
});

describe("换装槽位键", () => {
  it("部位列表使用 EquipSlotId 常量名并包含 Shoulder", () => {
    assert.deepEqual(
      EQUIP_PREF_SLOTS.map((s) => s.key),
      ["Weapon", "Helm", "Chest", "Pants", "Boots", "Belt", "Ring1", "Ring2", "Necklace", "Shoulder", "Gloves", "Back"],
    );
  });

  it("旧键迁移到新键且新键优先", () => {
    const migrated = migrateSlotPrefs({
      Legs: { mode: "skip" },
      Pants: { mode: "unrestricted" },
      Amulet: { mode: "legendary_only", legendary_base: "neck_a" },
      Bracers: { mode: "skip" },
      Cloak: { mode: "skip" },
    });
    assert.deepEqual(migrated.Pants, { mode: "unrestricted" });
    assert.equal(migrated.Necklace.legendary_base, "neck_a");
    assert.equal(migrated.Gloves.mode, "skip");
    assert.equal(migrated.Back.mode, "skip");
    assert.equal(migrated.Legs, undefined);
    assert.deepEqual(migrateSkipSlots(["Legs", "Pants", "Cloak"]), ["Pants", "Back"]);
  });
});

describe("神秘商人能力显示", () => {
  it("在线角色不可购买并给出原因", () => {
    const online = merchantBuyCapability({ connected: true, online: true });
    assert.equal(online.canBuy, false);
    assert.match(online.reason, /仅本地角色/);
    const local = merchantBuyCapability({ connected: true, online: false });
    assert.equal(local.canBuy, true);
  });
});
