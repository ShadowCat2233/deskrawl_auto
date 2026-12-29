// 组合页容器：将多个相关子页签收敛到一个主入口内，只激活并轮询当前可见子页。

import { el, replace } from "./dom.js";

export function createHub(root, items, options = {}) {
  const { onSubChange } = options;
  let activeId = items[0]?.id ?? null;
  let mounted = false;

  const bar = el("div", { class: "subtabs glass-inset", attrs: { role: "tablist" } });
  const body = el("div", { class: "hub-body" });
  const panels = new Map();
  const views = new Map();
  const buttons = new Map();

  for (const item of items) {
    const btn = el("button", {
      type: "button",
      class: "subtab",
      text: item.label,
      attrs: { role: "tab", "aria-selected": "false" },
      on: {
        click: () => select(item.id),
      },
    });
    const panel = el("div", { class: "hub-panel", hidden: true, attrs: { role: "tabpanel" } });
    buttons.set(item.id, btn);
    panels.set(item.id, panel);
    views.set(item.id, item.create(panel));
    bar.append(btn);
    body.append(panel);
  }

  replace(root, bar, body);

  function syncDom() {
    for (const item of items) {
      const selected = item.id === activeId;
      buttons.get(item.id).setAttribute("aria-selected", selected ? "true" : "false");
      panels.get(item.id).hidden = !mounted || !selected;
    }
  }

  function select(id, notifyMeta = true) {
    if (!views.has(id)) return;
    if (id === activeId && mounted) {
      syncDom();
      return;
    }
    if (mounted && activeId && activeId !== id) {
      views.get(activeId)?.hide?.();
    }
    activeId = id;
    syncDom();
    if (mounted) {
      views.get(activeId)?.show?.();
    }
    if (notifyMeta) {
      const meta = items.find((item) => item.id === activeId);
      onSubChange?.(meta);
    }
  }

  syncDom();

  return {
    show(subId) {
      if (mounted && subId && views.has(subId) && subId !== activeId) views.get(activeId)?.hide?.();
      if (subId && views.has(subId)) {
        activeId = subId;
      }
      mounted = true;
      syncDom();
      views.get(activeId)?.show?.();
      const meta = items.find((item) => item.id === activeId);
      onSubChange?.(meta);
    },
    hide() {
      if (!mounted) return;
      mounted = false;
      syncDom();
      views.get(activeId)?.hide?.();
    },
    select,
    active() {
      return activeId;
    },
  };
}
