// 页面入口：全局状态、单层顶部导航、启动自动连接、顶部全局控制栏与事件订阅。

import { isActive } from "./managed.js";
import * as api from "./api.js";
import { enableOnlineWrites } from "./consent.js";
import { button, confirmDialog, el, icon, replace, toast } from "./dom.js";
import { documentWarnings, errorSummary, gameStatusText } from "./logic.js";
import { createHub } from "./hub.js";
import { createManagedHub } from "./view-managed-hub.js";
import { createRulesStudio } from "./view-rules-studio.js";
import { createBagHub } from "./view-bag-hub.js";
import { createPlanPreview } from "./view-plan.js";
import { createFarmView } from "./view-farm.js";
import { createReceipts } from "./view-receipts.js";
import { createLogs } from "./view-logs.js";
import { createSettings } from "./view-settings.js";
import { createSteam } from "./view-steam.js";
import { createAdapt } from "./view-adapt.js";

const TABS = ["managed", "rules", "bag", "plan", "logs", "settings"];

const MOOD_STORAGE_KEY = "deskrawl.ui.mood.v2";
const VALID_MOODS = ["obsidian", "light"];

function readSavedMood() {
  try {
    const saved = window.localStorage.getItem(MOOD_STORAGE_KEY);
    return VALID_MOODS.includes(saved) ? saved : "obsidian";
  } catch {
    return "obsidian";
  }
}

function applyUiMood(mood) {
  const next = VALID_MOODS.includes(mood) ? mood : "obsidian";
  document.documentElement.dataset.mood = next;
  try {
    window.localStorage.setItem(MOOD_STORAGE_KEY, next);
  } catch {
    // 无本地存储权限时仍保持当前会话生效。
  }
  return next;
}

const initialMood = applyUiMood(readSavedMood());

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
  uiMood: initialMood,
};

let silentConnectInFlight = false;
const listeners = new Set();

function notify(change) {
  for (const listener of listeners) {
    listener(change);
  }
}

function reportError(err, prefix = "") {
  if (err instanceof api.ApiError) {
    if (err.info.sessionExpired) return;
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
        reportError(err, "读取背包失败：");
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
  openSteam(focus) {
    store.steamFocus = focus;
    selectTab("settings", false, "steam");
    notify("steam-focus");
  },
  navigate(tab, subTab = null) {
    if (tab === "home" || tab === "auto") {
      selectTab("managed", false);
      return;
    }
    if (tab === "items") {
      selectTab("bag", false);
      return;
    }
    if (tab === "m14") {
      if (subTab === "steam" || subTab === "trade") selectTab("settings", false, "steam");
      else selectTab("managed", false);
      return;
    }
    selectTab(tab, false, subTab);
  },
  connected() {
    return store.state?.game?.status === "connected";
  },
  getUiMood() {
    return store.uiMood;
  },
  setUiMood(mood) {
    store.uiMood = applyUiMood(mood);
    notify("mood");
  },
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

// ---- 顶部全局连接与状态栏 ----
function renderGameBar() {
  const host = document.getElementById("game-bar");
  const state = store.state;
  const game = state?.game ?? { status: "disconnected" };
  const busy = state?.operation?.status === "running";
  const connected = game.status === "connected";
  const onlineReadOnly = connected && state?.write_allowed !== true && state?.writes?.online === true;

  const pill = el(
    "span",
    { class: "status-pill", data: { status: game.status } },
    icon("plug"),
    el("span", { text: connected ? "已连接游戏" : gameStatusText(game) }),
  );
  const parts = [pill];

  if (onlineReadOnly) {
    parts.push(
      button("开启在线操作", (e) => ctx.run(e.currentTarget, () => enableOnlineWrites(ctx)), {
        kind: "primary",
        disabled: busy,
      }),
    );
  }

  if (connected) {
    parts.push(
      button("刷新数据", (e) => ctx.run(e.currentTarget, () => api.post("/game/refresh")), {
        iconName: "refresh",
        disabled: busy,
      }),
      button("断开", (e) => ctx.run(e.currentTarget, () => api.post("/game/disconnect")), { disabled: busy }),
      button(
        "关闭游戏",
        async (e) => {
          const node = e.currentTarget;
          const ok = await confirmDialog({
            title: "关闭游戏",
            body: ["将向游戏窗口发送正常关闭请求（不会强杀进程），保存存档时会自动拒绝以防丢档。"],
            confirmText: "正常关闭游戏",
            danger: true,
          });
          if (!ok) return;
          await ctx.run(node, async () => {
            await api.post("/game/close", { confirm: true });
            toast("已发送关闭游戏请求。", "ok");
          });
        },
        { kind: "danger-ghost", disabled: busy },
      ),
    );
  } else {
    parts.push(
      button(
        "连接游戏",
        (e) => {
          silentConnectInFlight = false;
          return ctx.run(e.currentTarget, () => api.post("/game/connect"));
        },
        { iconName: "plug", kind: "primary", disabled: busy || game.status === "connecting" },
      ),
      button(
        "启动游戏",
        (e) =>
          ctx.run(e.currentTarget, async () => {
            const res = await api.post("/game/launch", { confirm: true });
            toast(res?.message || "已请求 Steam 启动游戏，进角色后点连接游戏即可。", "ok");
          }),
        { disabled: busy },
      ),
    );
  }

  if (store.events !== "open") {
    parts.push(el("span", { class: "muted small", text: "同步中…" }));
  }
  replace(host, ...parts);

  // 更新导航指示点与规则数量徽标
  const dot = document.getElementById("dot-managed");
  if (dot) {
    const runningManaged = isActive(store.state?.managed?.state) || store.state?.managed?.state === "paused";
    dot.hidden = !runningManaged;
  }
  const rulesBadge = document.getElementById("count-rules");
  if (rulesBadge) {
    const enabledCount = (store.rules?.document?.rules ?? []).filter((r) => r.enabled).length;
    rulesBadge.textContent = String(enabledCount);
    rulesBadge.hidden = enabledCount === 0;
  }
}

function renderBanners() {
  const host = document.getElementById("banners");
  const state = store.state;
  const items = [];
  for (const text of documentWarnings(state?.documents)) {
    items.push(el("p", { class: "banner banner-warn" }, icon("warn"), el("span", { text })));
  }
  if (state?.game?.status === "failed" && state.game.message && !silentConnectInFlight) {
    items.push(el("p", { class: "banner banner-error" }, icon("warn"), el("span", { text: `连接未成功：${state.game.message}` })));
  }
  if (state?.catalog?.status === "loading") {
    items.push(el("p", { class: "banner" }, el("span", { text: "正在读取游戏物品目录，中文名称与图标稍后显示…" })));
  }
  replace(host, ...items);
}

// ---- 标签页切换 ----
const views = {};
let activeTab = "managed";

function selectTab(name, focus = false, subTab = null) {
  if (!TABS.includes(name)) return;
  if (activeTab !== name) {
    views[activeTab]?.hide?.();
  }
  activeTab = name;
  for (const tab of TABS) {
    const tabButton = document.getElementById(`tab-${tab}`);
    const panel = document.getElementById(`panel-${tab}`);
    const selected = tab === name;
    tabButton.setAttribute("aria-selected", selected ? "true" : "false");
    tabButton.tabIndex = selected ? 0 : -1;
    panel.hidden = !selected;
    if (selected && focus) tabButton.focus();
  }
  views[name]?.show?.(subTab);
}

function setupTabs() {
  const list = document.getElementById("tabs");
  list.addEventListener("click", (event) => {
    const tab = event.target.closest("[data-tab]");
    if (tab) selectTab(tab.dataset.tab);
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

// ---- 事件流 ----
let lastSnapshotAt = null;
let lastGameStatus = null;
let lastLanguage = null;
let lastCatalogStatus = null;

function applyState(state) {
  store.state = state;
  const status = state.game?.status;
  const snapshotAt = state.game?.snapshot_at ?? null;
  const language = state.catalog?.language ?? null;
  const catalogStatus = state.catalog?.status;
  if (status === "connected") silentConnectInFlight = false;
  if (status !== lastGameStatus) {
    lastGameStatus = status;
    if (status === "connected") {
      ctx.loadCatalog();
      ctx.loadRules();
      ctx.loadStorage();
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
    if (store.state) store.state.operation = data;
    if (data.kind !== "write") {
      if (data.status === "failed") {
        if (!(silentConnectInFlight && data.kind === "connect")) {
          toast(`操作失败：${data.message ?? ""}`, "error");
        }
        if (data.kind === "connect") silentConnectInFlight = false;
      } else if (data.status === "done") {
        if (data.kind === "connect") silentConnectInFlight = false;
        if (data.message && !silentConnectInFlight) toast(data.message, "ok");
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
    if (activeTab === "bag" && ctx.connected()) {
      ctx.loadStorage();
    }
  }
}

function showExpired() {
  document.getElementById("expired").hidden = false;
}

async function tryAutoConnect() {
  const status = store.state?.game?.status;
  const busy = store.state?.operation?.status === "running";
  if (status !== "disconnected" || busy) return;
  silentConnectInFlight = true;
  try {
    await api.post("/game/connect");
  } catch {
    silentConnectInFlight = false;
  }
}

async function start() {
  api.onSessionExpired(showExpired);
  if (!api.hasToken()) {
    showExpired();
    return;
  }
  setupTabs();
  views.managed = createManagedHub(ctx, document.getElementById("panel-managed"));
  views.rules = createRulesStudio(ctx, document.getElementById("panel-rules"));
  views.bag = createBagHub(ctx, document.getElementById("panel-bag"));
  views.plan = createHub(document.getElementById("panel-plan"), [
    { id: "preview", label: "本趟掉落预览", create: (p) => createPlanPreview(ctx, p) },
    { id: "efficiency", label: "刷图经验效率推荐", create: (p) => createFarmView(ctx, p) },
  ]);
  views.logs = createHub(document.getElementById("panel-logs"), [
    { id: "receipts", label: "操作记录与备份", create: (p) => createReceipts(ctx, p) },
    { id: "faults", label: "故障与系统日志", create: (p) => createLogs(ctx, p) },
  ]);
  views.settings = createHub(document.getElementById("panel-settings"), [
    { id: "general", label: "基础设置", create: (p) => createSettings(ctx, p) },
    { id: "steam", label: "Steam 市场", create: (p) => createSteam(ctx, p) },
    { id: "adapt", label: "版本适配", create: (p) => createAdapt(ctx, p) },
  ]);

  window.addEventListener("pagehide", () => views[activeTab]?.hide?.());
  ctx.onChange((change) => {
    if (["state", "operation", "managed", "rules"].includes(change)) {
      renderGameBar();
      renderBanners();
    }
  });
  selectTab("managed");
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
  void tryAutoConnect();
}

document.addEventListener("DOMContentLoaded", start);
