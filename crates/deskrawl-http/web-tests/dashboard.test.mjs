import test from "node:test";
import assert from "node:assert/strict";
import {
  buildDashboardManagedSettings,
  cleanupPresetIdFromDisposition,
  defaultDashboardPlan,
  diagnoseDashboardBlocker,
} from "../web/assets/dashboard.js";

const sampleMap = { map_key: "Forest_1", name: "迷雾森林", map_type: "Normal", eligible: true };
const okState = { game: { status: "connected", pid: 42 }, write_allowed: true };
const okView = {
  state: { status: "idle" },
  preview: { available: true },
  executor_status: { status: "available" },
  bulk_applied_before: true,
};
const okStorage = { layout: { pages: [{ unlocked: true, free: 12 }] } };

test("defaultDashboardPlan 识别已有刷图与清包配置并给出开箱默认值", () => {
  const fresh = defaultDashboardPlan({}, [sampleMap]);
  assert.equal(fresh.mode, "single_map");
  assert.equal(fresh.map, "Forest_1");
  assert.equal(fresh.cleanupPreset, "deposit_all");
  assert.equal(fresh.fullBag, "return_town");

  const saved = defaultDashboardPlan(
    {
      time_budget_minutes: 120,
      deep: {
        enabled: true,
        strategy: "push_map",
        full_bag: "ignore",
        equip_upgrade: { enabled: true },
        disposition: {
          enabled: true,
          common: "sell",
          uncommon: "sell",
          rare: "salvage",
          legendary: "deposit",
          divine: "deposit",
        },
      },
    },
    [sampleMap],
  );
  assert.equal(saved.mode, "push_map");
  assert.equal(saved.minutes, 120);
  assert.equal(saved.cleanupPreset, "sell_low_salvage_rare");
  assert.equal(saved.autoEquip, true);
});

test("buildDashboardManagedSettings 生成合法的托管与分桶处置配置", () => {
  const plan = {
    mode: "single_map",
    map: "Forest_1",
    minutes: 60,
    fullBag: "return_town",
    cleanupPreset: "sell_low_salvage_rare",
    pickupGround: true,
    carriageCollect: true,
    autoEquip: true,
    autoChests: false,
  };
  const settings = buildDashboardManagedSettings(plan);
  assert.equal(settings.auto_execute, true);
  assert.equal(settings.deep.enabled, true);
  assert.equal(settings.deep.primary_map_id, "Forest_1");
  assert.equal(settings.deep.equip_upgrade.enabled, true);
  assert.equal(settings.deep.disposition.enabled, true);
  assert.equal(settings.deep.disposition.common, "sell");
  assert.equal(settings.deep.disposition.rare, "salvage");
  assert.equal(settings.deep.disposition.divine, "deposit");

  const townOnly = buildDashboardManagedSettings({ ...plan, mode: "town_only" });
  assert.equal(townOnly.deep.enabled, false);
  assert.equal(townOnly.auto_execute, true);
});

test("cleanupPresetIdFromDisposition 正确识别默认、预设与自定义", () => {
  assert.equal(cleanupPresetIdFromDisposition({ enabled: false }), "deposit_all");
  assert.equal(
    cleanupPresetIdFromDisposition({
      enabled: true,
      common: "salvage",
      uncommon: "salvage",
      rare: "salvage",
      legendary: "deposit",
      divine: "deposit",
    }),
    "salvage_all_keep_leg",
  );
  assert.equal(
    cleanupPresetIdFromDisposition({
      enabled: true,
      common: "sell",
      uncommon: "keep",
      rare: "keep",
      legendary: "keep",
      divine: "keep",
    }),
    "custom",
  );
});

test("diagnoseDashboardBlocker 对在线只读和满仓返回就地一键修复指引", () => {
  const plan = { mode: "single_map", map: "Forest_1", cleanupPreset: "deposit_all" };
  assert.equal(
    diagnoseDashboardBlocker({ state: okState, managedView: okView, storage: okStorage, plan }),
    null,
  );

  const online = diagnoseDashboardBlocker({
    state: { ...okState, write_allowed: false, writes: { online: true } },
    managedView: okView,
    storage: okStorage,
    plan,
  });
  assert.equal(online.action, "enable_online");

  const full = diagnoseDashboardBlocker({
    state: okState,
    managedView: okView,
    storage: { layout: { pages: [{ unlocked: true, free: 0 }] } },
    plan,
  });
  assert.equal(full.action, "open_storage");

  const softFirst = diagnoseDashboardBlocker({
    state: okState,
    managedView: { ...okView, bulk_applied_before: false },
    storage: okStorage,
    plan: { ...plan, cleanupPreset: "sell_low_salvage_rare" },
  });
  assert.equal(softFirst.softWarning, true);
});
