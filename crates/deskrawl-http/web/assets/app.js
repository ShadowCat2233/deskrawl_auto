// 页面入口：全局状态、标签页、顶部连接栏与事件订阅。

import * as api from "./api.js";
import { button, confirmDialog, el, icon, replace, toast } from "./dom.js";
import { documentWarnings, errorSummary, gameStatusText } from "./logic.js";
import { createInventory } from "./view-inventory.js";
import { createStorage } from "./view-storage.js";
import { createCharacter } from "./view-character.js";
import { createPlanPreview } from "./view-plan.js";
import { createFarmView } from "./view-farm.js";
import { createRules } from "./view-rules.js";
import { createCombos } from "./view-combos.js";
import { createAdapt } from "./view-adapt.js";
import { createLogs } from "./view-logs.js";
import { createReceipts } from "./view-receipts.js";
import { createSettings } from "./view-settings.js";
import { createManaged } from "./view-managed.js";
import { createSteam } from "./view-steam.js";
import { createM14 } from "./view-m14.js";

const TABS = ["inventory", "storage", "character", "plan", "farm", "rules", "combos", "managed", "steam", "m14", "adapt", "receipts", "logs", "settings"];

const store = {
  state: null,
  catalog: null,
  snapshot: null,
  snapshotError: null,
  character: null,
  characterError: null,
  storage: null,
  storageError: null,
  rules: null,
  settings: null,
  update: null,
  steam: null,
  steamFocus: null,
  operation: null,
  events: "connecting",
};

const listeners = new Set();

function notify(change) {
  for (const listener of listeners) {
    listener(change);
  }
}

function reportError(err, prefix = "") {
  if (err instanceof api.ApiError) {
    if (err.info.sessionExpired) {
      return;
    }
    toast(prefix + errorSummary(err.info), "error");
  } else {
    toast(prefix + String(err), "error");
  }
}

const ctx = {
  store,
  api,
  reportError,
  onChange(listener) {
    listeners.add(listener);
  },
  async loadState() {
    try {
      store.state = await api.get("/state");
      notify("state");
    } catch (err) {
      reportError(err);
    }
  },
  async loadCatalog() {
    try {
      store.catalog = await api.get("/catalog");
    } catch (err) {
      store.catalog = null;
      if (!(err instanceof api.ApiError && err.info.code === "not_connected")) {
        reportError(err);
      }
    }
    notify("catalog");
  },
  async loadSnapshot() {
    try {
      store.snapshot = await api.get("/game/snapshot");
      store.snapshotError = null;
    } catch (err) {
      store.snapshot = null;
      store.snapshotError = err instanceof api.ApiError ? err.info : null;
      if (!(err instanceof api.ApiError && err.info.code === "not_connected")) {
        reportError(err, "读取快照失败：");
      }
    }
    notify("snapshot");
  },
  async loadCharacter() {
    try {
      store.character = await api.get("/character");
      store.characterError = null;
    } catch (err) {
      store.character = null;
      store.characterError = err instanceof api.ApiError ? err.info : null;
      if (!(err instanceof api.ApiError && err.info.code === "not_connected")) {
        reportError(err, "读取角色装备失败：");
      }
    }
    notify("character");
  },
  async loadStorage() {
    try {
      store.storage = await api.get("/storage");
      store.storageError = null;
    } catch (err) {
      store.storage = null;
      store.storageError = err instanceof api.ApiError ? err.info : null;
      if (!(err instanceof api.ApiError && err.info.code === "not_connected")) {
        reportError(err, "读取仓库信息失败：");
      }
    }
    notify("storage");
  },
  async loadRules() {
    try {
      store.rules = await api.get("/rules");
      notify("rules");
    } catch (err) {
      reportError(err, "读取规则失败：");
    }
  },
  async loadSettings() {
    try {
      store.settings = await api.get("/settings");
      notify("settings");
    } catch (err) {
      reportError(err, "读取设置失败：");
    }
  },
  async loadUpdate() {
    try {
      store.update = await api.get("/update");
      notify("update");
    } catch (err) {
      reportError(err, "读取更新状态失败：");
    }
  },
  // 背包详情的“在 Steam 中查看行情”：切换到 Steam 页并按该物品筛选。
  openSteam(focus) {
    store.steamFocus = focus;
    selectTab("steam");
    notify("steam-focus");
  },
  connected() {
    return store.state?.game?.status === "connected";
  },
  // 带忙碌状态的按钮操作：执行期间禁用按钮。
  async run(buttonNode, action) {
    if (buttonNode) buttonNode.disabled = true;
    try {
      return await action();
    } catch (err) {
      reportError(err);
      return undefined;
    } finally {
      if (buttonNode) buttonNode.disabled = false;
    }
  },
};

// ---- 顶部连接栏 ----

function renderGameBar() {
  const host = document.getElementById("game-bar");
  const state = store.state;
  const game = state?.game ?? { status: "disconnected" };
  const busy = state?.operation?.status === "running";
  const pill = el(
    "span",
    { class: "status-pill", data: { status: game.status } },
    icon("plug"),
    el("span", { text: gameStatusText(game) }),
  );
  const parts = [pill];
  if (game.status === "connected") {
    parts.push(
      button("刷新快照", (e) => ctx.run(e.currentTarget, () => api.post("/game/refresh")), {
        iconName: "refresh",
        disabled: busy,
      }),
      button("断开", (e) => ctx.run(e.currentTarget, () => api.post("/game/disconnect")), {
        disabled: busy,
      }),
      button(
        "关闭游戏",
        async (e) => {
          const node = e.currentTarget;
          const ok = await confirmDialog({
            title: "关闭游戏",
            body: [
              "将向已连接的游戏主窗口发送正常关闭消息（WM_CLOSE），不会强制结束进程。",
              "若存档系统正在保存，后端会拒绝关闭以保护存档。",
            ],
            confirmText: "发送关闭请求",
            danger: true,
          });
          if (!ok) return;
          await ctx.run(node, async () => {
            await api.post("/game/close", { confirm: true });
            toast("已向游戏窗口发送正常关闭请求。", "ok");
          });
        },
        { kind: "danger-ghost", disabled: busy },
      ),
    );
  } else {
    parts.push(
      button("连接游戏", (e) => ctx.run(e.currentTarget, () => api.post("/game/connect")), {
        iconName: "plug",
        kind: "primary",
        disabled: busy || game.status === "connecting",
      }),
      button(
        "启动游戏",
        (e) =>
          ctx.run(e.currentTarget, async () => {
            const res = await api.post("/game/launch", { confirm: true });
            toast(res?.message || "已发送启动请求。", "ok");
          }),
        { disabled: busy },
      ),
    );
  }
  if (store.events !== "open") {
    parts.push(el("span", { class: "muted small", text: "事件连接中断，正在重连……" }));
  }
  replace(host, ...parts);
}

function renderBanners() {
  const host = document.getElementById("banners");
  const state = store.state;
  const items = [];
  for (const text of documentWarnings(state?.documents)) {
    items.push(el("p", { class: "banner banner-warn" }, icon("warn"), el("span", { text })));
  }
  if (state?.game?.status === "failed" && state.game.message) {
    items.push(
      el("p", { class: "banner banner-error" }, icon("warn"), el("span", { text: `连接失败：${state.game.message}` })),
    );
  }
  if (state?.catalog?.status === "loading") {
    items.push(el("p", { class: "banner" }, el("span", { text: "正在加载物品目录，物品名稍后显示……" })));
  } else if (state?.catalog?.status === "failed") {
    items.push(
      el(
        "p",
        { class: "banner banner-warn" },
        icon("warn"),
        el("span", { text: `物品目录加载失败，暂时只显示常量名：${state.catalog.message ?? ""}` }),
      ),
    );
  }
  if (state?.monitor?.error) {
    items.push(
      el("p", { class: "banner banner-warn" }, icon("warn"), el("span", { text: `自动刷新失败：${state.monitor.error}` })),
    );
  }
  replace(host, ...items);
}

// ---- 标签页 ----

const views = {};
let activeTab = "inventory";

function selectTab(name, focus = false) {
  if (!TABS.includes(name)) {
    return;
  }
  const previousTab = activeTab;
  if (previousTab !== name) {
    views[previousTab]?.hide?.();
  }
  activeTab = name;
  for (const tab of TABS) {
    const tabButton = document.getElementById(`tab-${tab}`);
    const panel = document.getElementById(`panel-${tab}`);
    const selected = tab === name;
    tabButton.setAttribute("aria-selected", selected ? "true" : "false");
    tabButton.tabIndex = selected ? 0 : -1;
    panel.hidden = !selected;
    if (selected && focus) {
      tabButton.focus();
    }
  }
  views[name]?.show?.();
}

function setupTabs() {
  const list = document.getElementById("tabs");
  list.addEventListener("click", (event) => {
    const tab = event.target.closest("[data-tab]");
    if (tab) {
      selectTab(tab.dataset.tab);
    }
  });
  list.addEventListener("keydown", (event) => {
    const index = TABS.indexOf(activeTab);
    let next = null;
    if (event.key === "ArrowRight") next = TABS[(index + 1) % TABS.length];
    if (event.key === "ArrowLeft") next = TABS[(index + TABS.length - 1) % TABS.length];
    if (event.key === "Home") next = TABS[0];
    if (event.key === "End") next = TABS[TABS.length - 1];
    if (next) {
      event.preventDefault();
      selectTab(next, true);
    }
  });
}

// ---- 事件 ----

let lastSnapshotAt = null;
let lastGameStatus = null;
let lastLanguage = null;

function applyState(state) {
  store.state = state;
  const status = state.game?.status;
  const snapshotAt = state.game?.snapshot_at ?? null;
  const language = state.catalog?.language ?? null;
  const catalogStatus = state.catalog?.status;
  if (status !== lastGameStatus) {
    lastGameStatus = status;
    if (status === "connected") {
      ctx.loadCatalog();
      ctx.loadRules();
    } else {
      store.catalog = null;
      store.snapshot = null;
      store.character = null;
      store.storage = null;
      notify("catalog");
      notify("snapshot");
      notify("character");
      notify("storage");
    }
  }
  if (status === "connected" && (snapshotAt !== lastSnapshotAt || language !== lastLanguage)) {
    ctx.loadSnapshot();
    ctx.loadCharacter();
  }
  if (catalogStatus === "ready" && store.catalog && language !== lastLanguage) {
    ctx.loadCatalog();
  }
  lastSnapshotAt = snapshotAt;
  lastLanguage = language;
  notify("state");
}

let lastCatalogStatus = null;

function handleEvent(name, data) {
  if (name === "state") {
    const catalogStatus = data.catalog?.status;
    applyState(data);
    if (catalogStatus !== lastCatalogStatus) {
      lastCatalogStatus = catalogStatus;
      if (catalogStatus === "ready") {
        ctx.loadCatalog();
        ctx.loadSnapshot();
        ctx.loadCharacter();
      }
    }
  } else if (name === "operation") {
    store.operation = data;
    if (store.state) {
      store.state.operation = data;
    }
    // 写操作的结果由发起处的对话框与回执页展示。
    if (data.kind !== "write") {
      if (data.status === "failed") {
        toast(`操作失败：${data.message ?? ""}`, "error");
      } else if (data.status === "done" && data.message) {
        toast(data.message, "ok");
      }
    }
    notify("operation");
    if ((data.kind === "write" || data.kind?.startsWith("steam_")) && data.status !== "running") {
      notify("receipts");
    }
  } else if (name === "receipt") {
    notify("receipts");
  } else if (name === "steam") {
    store.steam = data;
    notify("steam");
  } else if (name === "managed") {
    notify("managed");
  } else if (name === "update") {
    store.update = data;
    notify("update");
  } else if (name === "snapshot") {
    if (data.captured_at !== store.snapshot?.snapshot?.captured_at) {
      ctx.loadSnapshot();
    }
    if (activeTab === "storage" && ctx.connected()) {
      ctx.loadStorage();
    }
  }
}

function showExpired() {
  document.getElementById("expired").hidden = false;
  document.body.classList.add("is-expired");
}

async function start() {
  api.onSessionExpired(showExpired);
  if (!api.hasToken()) {
    showExpired();
    return;
  }
  setupTabs();
  views.inventory = createInventory(ctx, document.getElementById("panel-inventory"));
  views.storage = createStorage(ctx, document.getElementById("panel-storage"));
  views.character = createCharacter(ctx, document.getElementById("panel-character"));
  views.plan = createPlanPreview(ctx, document.getElementById("panel-plan"));
  views.farm = createFarmView(ctx, document.getElementById("panel-farm"));
  window.addEventListener("pagehide", () => {
    views[activeTab]?.hide?.();
  });
  views.rules = createRules(ctx, document.getElementById("panel-rules"));
  views.combos = createCombos(ctx, document.getElementById("panel-combos"));
  views.managed = createManaged(ctx, document.getElementById("panel-managed"));
  views.steam = createSteam(ctx, document.getElementById("panel-steam"));
  views.m14 = createM14(ctx, document.getElementById("panel-m14"));
  views.adapt = createAdapt(ctx, document.getElementById("panel-adapt"));
  views.receipts = createReceipts(ctx, document.getElementById("panel-receipts"));
  views.logs = createLogs(ctx, document.getElementById("panel-logs"));
  views.settings = createSettings(ctx, document.getElementById("panel-settings"));
  ctx.onChange((change) => {
    if (change === "state" || change === "operation") {
      renderGameBar();
      renderBanners();
    }
  });
  selectTab("inventory");
  renderGameBar();
  await Promise.all([ctx.loadRules(), ctx.loadSettings(), ctx.loadUpdate()]);
  try {
    applyState(await api.get("/state"));
  } catch (err) {
    reportError(err);
  }
  api.subscribe(handleEvent, (status) => {
    store.events = status === "open" ? "open" : "retry";
    renderGameBar();
  });
}

document.addEventListener("DOMContentLoaded", start);
