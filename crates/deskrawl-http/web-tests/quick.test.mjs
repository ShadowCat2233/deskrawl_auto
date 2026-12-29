import test from "node:test";
import assert from "node:assert/strict";
import { storageHint, mapLabel, normalMaps, quickSettings, cannotStart, startQuick } from "../web/assets/quick.js";

const map = { map_type: "Normal", eligible: true, map_key: "Forest_1", name: "森林" };
const plan = { map: map.map_key, full: "pause", minutes: 30 };
const state = { game: { status: "connected", pid: 2 }, write_allowed: true };
const view = { state: { status: "idle" }, preview: { available: true }, executor_status: { status: "available" } };

test("只展示当前能进入的普通地图", () => {
  const bad = [{ requirements: [{ required: 1 }] }, { map_type: "Mythic" }, { map_type: "WorldBoss" }, { eligible: false },
    { material_ok: false }, { map_key: "bad map" }, { is_locked_in_demo: true }];
  assert.deepEqual(normalMaps({ maps: [map, ...bad.map(m => ({ ...map, ...m }))] }), [map]);
});

test("自动挂机只存仓，存仓提醒不开自动执行", () => {
  assert.deepEqual(quickSettings(plan), { action: "deposit", auto_execute: true, time_budget_minutes: 30,
    deep: { enabled: true, strategy: "single_map", primary_map_id: "Forest_1", full_bag: "pause",
      pickup_ground: true, carriage_collect: true } });
  assert.equal(quickSettings({ ...plan, map: "" }).auto_execute, false);
  assert.throws(() => quickSettings({ ...plan, full: "sell" }));
  assert.throws(() => quickSettings({ ...plan, minutes: -1 }));
});

test("只读、非城镇、已有任务时阻止启动", () => {
  assert.ok(cannotStart({ ...state, write_allowed: false }, view, plan.map));
  assert.ok(cannotStart(state, { ...view, preview: { available: true, readiness: "战斗中" } }, plan.map));
  assert.ok(cannotStart(state, { ...view, state: { status: "paused" } }, plan.map));
  assert.equal(cannotStart(state, { ...view, executor_status: null }, ""), "");
});

function fixture(overrides = {}, fail = "") {
  const calls = [];
  const responses = { "/storage": { layout: { pages: [{ unlocked: true, free: 2 }] } }, "/rules": { revision: "a" }, "/state": state, "/managed": view,
    "/farm/overview": { maps: [map] }, ...overrides };
  const ctx = { loadRules() {}, loadSnapshot() {}, api: {
    get: async path => responses[path],
    post: async (path, body) => {
      calls.push(path);
      if (path === fail) throw Error("失败");
      return { ...view, settings: body?.settings, drag_confirmed: true };
    },
  } };
  return { calls, start: () => startQuick(ctx, plan, [{ id: "tpl" }], "a", 2, () => {}) };
}

test("地图、游戏进程或保护规则已变化时不写入", async () => {
  for (const data of [{ "/farm/overview": { maps: [] } }, { "/rules": { revision: "b" } },
    { "/state": { ...state, game: { status: "connected", pid: 3 } } }]) {
    const f = fixture(data);
    await assert.rejects(f.start());
    assert.deepEqual(f.calls, []);
  }
});

test("确认流程中任意一步失败都不继续，不重发动作", async () => {
  const steps = ["/rules/import", "/managed", "/managed/drag-confirm", "/managed/run"];
  for (const [index, step] of steps.entries()) {
    const f = fixture({}, step);
    await assert.rejects(f.start());
    assert.deepEqual(f.calls, steps.slice(0, index + 1));
  }
  const ok = fixture();
  await ok.start();
  assert.deepEqual(ok.calls, steps);
});

test("同名地图按关卡区分，等级相同时只显示一次", () => {
  assert.equal(mapLabel({ name: "灰烬之冠", map_key: "Volcano6", enemy_min_level: 70, enemy_max_level: 70 }),
    "灰烬之冠 · 第 6 关 · 怪物等级 70");
});

test("满仓只看已解锁页，不因总容量尚有空间而启动", async () => {
  const pages = Array.from({ length: 8 }, (_, i) => ({ unlocked: i < 4, free: i < 4 ? 0 : 50 }));
  const storage = { layout: { pages, capacity: 400 } };
  assert.match(storageHint(storage), /4 页仓库没有空格/);
  const f = fixture({ "/storage": storage });
  await assert.rejects(f.start(), /没有空格/);
  assert.deepEqual(f.calls, []);
  pages[0].free = 1;
  assert.equal(storageHint(storage), "");
});

test("窗口隐藏时告诉玩家如何恢复，不显示内部窗口术语", () => {
  const hint = cannotStart(state, { ...view, executor_status: {
    status: "unavailable", reason: { detail: "进程 123 没有可见的无所有者顶层窗口" },
  } }, "Forest1");
  assert.match(hint, /恢复游戏窗口/);
  assert.doesNotMatch(hint, /顶层窗口/);
});

test("可用且无需材料的英雄地图纳入列表，不可用的排除", () => {
  const heroic = { map_type: "Heroic", eligible: true, map_key: "DesertHeroic", name: "塔赞荒漠 (英雄)" };
  const blocked = [
    { ...heroic, map_key: "ForestHeroic", eligible: false },
    { ...heroic, map_key: "LockedHeroic", is_unavailable: true },
    { ...heroic, map_key: "KeyHeroic", requirements: [{ required: 1 }] },
  ];
  assert.deepEqual(normalMaps({ maps: [map, heroic, ...blocked] }), [map, heroic]);
});
