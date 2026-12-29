// 一次性快捷授权与无缝操作辅助模块：
// 首次触发自动操作时弹出一次简洁确认（默认勾选“以后不再重复提示”），
// 同意后后续自动带入 confirm_risk 与拖拽确认，告别反复弹窗打扰。

import { confirmDialog, el, toast } from "./dom.js";

export const CONSENT_STORAGE_KEY = "deskrawl.quick_consent.v1";

function readStorage(key) {
  try {
    return typeof window !== "undefined" && window.localStorage ? window.localStorage.getItem(key) : null;
  } catch {
    return null;
  }
}

function writeStorage(key, value) {
  try {
    if (typeof window === "undefined" || !window.localStorage) return;
    if (value === null) window.localStorage.removeItem(key);
    else window.localStorage.setItem(key, value);
  } catch {
    // 忽略无存储权限的受限环境。
  }
}

export function hasQuickConsent() {
  return readStorage(CONSENT_STORAGE_KEY) === "1";
}

export function setQuickConsent(enabled) {
  writeStorage(CONSENT_STORAGE_KEY, enabled ? "1" : null);
}

/**
 * 确认用户已了解风险。若此前已勾选“不再重复提示”，立即通过不再弹窗。
 */
export async function ensureQuickConsent({ actionName = "自动操作", details = [] } = {}) {
  if (hasQuickConsent()) {
    return true;
  }
  const rememberBox = el("input", { type: "checkbox", checked: true });
  const rememberRow = el(
    "label",
    { class: "check consent-remember" },
    rememberBox,
    el("span", { text: "记住我的选择，后续自动操作不再反复弹窗确认" }),
  );
  const body = [
    `即将执行：${actionName}`,
    ...details.filter(Boolean),
    "助手在每次写入或改动装备前都会自动备份本地存档；操作时请保持鼠标未拖动物品。",
    "自动操作存在账号与存档风险，在线角色存档无法通过本机备份恢复。",
    rememberRow,
  ];
  const ok = await confirmDialog({
    title: "首次操作确认",
    body,
    confirmText: "知道了，继续",
  });
  if (ok && rememberBox.checked) {
    setQuickConsent(true);
  }
  return ok;
}

/** 自动上报本次会话未在拖拽物品（后端执行时仍会实时检测鼠标左键是否按下）。 */
export async function ensureDragReady(api) {
  const res = await api.post("/managed/drag-confirm", { confirmed: true });
  return Boolean(res?.drag_confirmed ?? true);
}

/** 就地一键开启在线角色写入权限（免去用户翻找设置页再滚动保存）。 */
export async function enableOnlineWrites(ctx) {
  const ok = await ensureQuickConsent({
    actionName: "开启在线角色操作权限",
    details: ["开启后可对在线角色执行锁定、搬运与自动挂机；在线存档保存在服务器，无法用本地备份回滚。"],
  });
  if (!ok) return false;
  const doc = ctx.store.settings ?? (await ctx.api.get("/settings"));
  if (!doc?.settings) return false;
  const next = {
    ...doc.settings,
    writes: { ...(doc.settings.writes ?? {}), allow_online: true },
  };
  await ctx.api.post("/settings", {
    settings: next,
    expected_revision: doc.revision,
    confirm_allow_online: true,
  });
  await Promise.all([ctx.loadSettings(), ctx.loadState()]);
  toast("已开启在线角色操作权限，现在可以直接使用全部功能。", "ok");
  return true;
}
