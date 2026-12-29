import test from "node:test";
import assert from "node:assert/strict";
import { createHome } from "../web/assets/view-home.js";

class Element {
  children = [];
  textContent = "";
  dataset = {};
  append(...nodes) {
    for (const child of nodes) {
      if (!child) continue;
      child.parent = this;
      this.children.push(child);
    }
  }
  prepend(child) {
    if (!child) return;
    child.parent = this;
    this.children.unshift(child);
  }
  get firstChild() {
    return this.children[0];
  }
  remove() {
    if (!this.parent) return;
    const idx = this.parent.children.indexOf(this);
    if (idx >= 0) this.parent.children.splice(idx, 1);
  }
  setAttribute() {}
  addEventListener(name, handler) {
    this[name] = handler;
  }
  get text() {
    return this.textContent + this.children.map((c) => (typeof c === "string" ? c : c.text || "")).join("");
  }
  get buttons() {
    return this.click ? [this] : this.children.flatMap((c) => (c?.buttons ? c.buttons : []));
  }
}
globalThis.Node = Element;
globalThis.document = {
  createElement: () => new Element(),
  createElementNS: () => new Element(),
  createTextNode: (t) => {
    const e = new Element();
    e.textContent = String(t);
    return e;
  },
  getElementById: () => null,
};

function setup() {
  const root = new Element();
  const calls = [];
  const store = {
    state: { game: { status: "disconnected" } },
    rules: { revision: "r1", document: { rules: [] } },
    storage: { layout: { pages: [{ unlocked: true, free: 10 }] } },
  };
  const home = createHome(
    {
      store,
      onChange() {},
      connected: () => store.state?.game?.status === "connected",
      run: (_, fn) => fn(),
      loadState: async () => {},
      loadStorage: async () => {},
      loadRules: async () => {},
      loadSnapshot: async () => {},
      api: {
        get: async (path) => {
          if (path === "/managed") return { state: { status: "idle" }, settings: {}, preview: { available: true }, executor_status: { status: "available" } };
          if (path === "/farm/overview") return { maps: [{ map_key: "Forest_1", name: "森林", map_type: "Normal", eligible: true }] };
          return {};
        },
        post: (...args) => calls.push(args),
      },
      navigate: (...args) => calls.push(args),
    },
    root,
  );
  return { root, store, calls, show: home.show };
}

test("未连接时显示连接游戏与启动游戏入口", async () => {
  const { root, calls } = setup();
  const labels = root.buttons.map((b) => b.text);
  assert.ok(labels.some((t) => t.includes("连接游戏")));
  assert.ok(labels.some((t) => t.includes("Steam 启动")));
  const launch = root.buttons.find((b) => b.text.includes("Steam 启动"));
  await launch.click({ currentTarget: launch });
  assert.deepEqual(calls[0], ["/game/launch", { confirm: true }]);
});

test("已连接但未读到背包时提示重新读取，在线角色显示一键开启按钮", () => {
  const { root, store, show } = setup();
  store.state.game.status = "connected";
  store.state.writes = { online: true };
  store.state.write_allowed = false;
  show();
  assert.match(root.text, /正在读取角色数据|重新读取/);

  store.snapshot = {
    snapshot: {
      containers: [
        { kind: "inventory", available: true, slots: [{ item: { id: 1 } }, { item: null }] },
        { kind: "storage", available: true, slots: [] },
      ],
    },
  };
  show();
  assert.match(root.text, /1 \/ 2 格/);
  assert.ok(root.buttons.some((b) => b.text.includes("开启在线")));
});

test("挂机运行中或暂停时直接展示实时进度看板", () => {
  const { root, store, show } = setup();
  store.state.game.status = "connected";
  for (const state of ["awaiting_user", "executing", "paused"]) {
    store.state.managed = { state };
    show();
    assert.match(root.text, /挂机已暂停|等待你在游戏中操作|锁定中/);
  }
});
