// 设置页：语言、监控、网络、写操作、数据目录、按区块重置。

import { ApiError } from "./api.js";
import { button, confirmDialog, el, field, replace, toast } from "./dom.js";
import { MONITOR_MAX, MONITOR_MIN } from "./logic.js";

const SECTIONS = [
  { value: "language", label: "语言" },
  { value: "monitor", label: "自动刷新" },
  { value: "network", label: "网络" },
  { value: "adapt", label: "适配包来源" },
  { value: "window", label: "窗口位置与大小" },
  { value: "writes", label: "写操作" },
  { value: "all", label: "全部设置" },
];

const ONLINE_RISK = "在线存档由服务器保存，本地备份无法回滚。";

export function createSettings(ctx, root) {
  const { store, api } = ctx;
  const form = el("form", { class: "card settings", attrs: { "aria-label": "设置" } });
  const resets = el("section", { class: "card" });
  replace(root, el("div", { class: "settings-layout" }, form, resets));

  function languages() {
    const list = store.state?.catalog?.languages ?? [];
    const chosen = store.settings?.settings?.language;
    return chosen && !list.includes(chosen) ? [...list, chosen] : list;
  }

  function render() {
    const doc = store.settings;
    if (!doc) {
      replace(form, el("p", { class: "muted", text: "正在读取设置……" }));
      return;
    }
    const settings = doc.settings;
    const language = el("select");
    const auto = store.state?.catalog?.language;
    language.append(el("option", { value: "", text: auto ? `自动（${auto}）` : "自动（简体中文优先）", selected: settings.language === null }));
    for (const name of languages()) {
      language.append(el("option", { value: name, text: name, selected: settings.language === name }));
    }
    const monitorOn = el("input", { type: "checkbox", checked: settings.monitor.enabled });
    const interval = el("input", { type: "number", min: MONITOR_MIN, max: MONITOR_MAX, step: 1, value: settings.monitor.interval_secs });
    const network = el("input", { type: "checkbox", checked: settings.network.enabled });
    const wasOnline = settings.writes?.allow_online === true;
    const allowOnline = el("input", {
      type: "checkbox",
      checked: wasOnline,
      on: {
        change: async () => {
          if (!allowOnline.checked || wasOnline) return;
          const ok = await confirmDialog({
            title: "允许对在线角色写入",
            body: [
              ONLINE_RISK,
              "写入可能在下一次服务器同步时被覆盖，或与服务器数据冲突。只在你清楚后果时打开，保存设置后生效。",
            ],
            confirmText: "我已了解风险，允许",
            danger: true,
          });
          allowOnline.checked = ok;
        },
      },
    });
    const errorHost = el("div");
    const saveButton = el("button", { type: "submit", class: "btn btn-primary", text: "保存设置" });
    form.onsubmit = async (event) => {
      event.preventDefault();
      const seconds = Number(interval.value);
      if (!Number.isInteger(seconds) || seconds < MONITOR_MIN || seconds > MONITOR_MAX) {
        replace(errorHost, el("p", { class: "error-title", text: `刷新间隔应为 ${MONITOR_MIN}–${MONITOR_MAX} 秒的整数。` }));
        return;
      }
      replace(errorHost);
      const next = {
        ...settings,
        language: language.value || null,
        monitor: { enabled: monitorOn.checked, interval_secs: seconds },
        network: { enabled: network.checked },
        writes: { ...settings.writes, allow_online: allowOnline.checked },
      };
      const body = { settings: next, expected_revision: doc.revision };
      if (allowOnline.checked && !wasOnline) {
        body.confirm_allow_online = true;
      }
      await ctx.run(saveButton, async () => {
        try {
          await api.post("/settings", body);
          toast("设置已保存。", "ok");
          await ctx.loadState();
        } catch (err) {
          if (err instanceof ApiError && err.info.code === "conflict") {
            toast("设置已在别处被修改，已重新读取。", "error");
          } else {
            throw err;
          }
        } finally {
          await ctx.loadSettings();
        }
      });
    };
    replace(
      form,
      el("h2", { text: "设置" }),
      doc.status && doc.status !== "ok"
        ? el("p", { class: "banner banner-warn", text: "设置文件异常，当前使用默认值。保存会先备份原文件再写入。" })
        : null,
      field("物品名称语言", language, languages().length ? "列表来自游戏的本地化表。" : "连接游戏并加载物品目录后可选择全部语言。"),
      el("label", { class: "check" }, monitorOn, el("span", { text: "自动刷新快照" })),
      field("刷新间隔（秒）", interval, `${MONITOR_MIN}–${MONITOR_MAX} 秒`),
      el("label", { class: "check" }, network, el("span", { text: "允许联网（关闭后禁止一切远程请求）" })),
      store.state?.offline && settings.network.enabled
        ? el("p", { class: "muted small", text: "本次以 --offline 启动，联网已被命令行禁止。" })
        : null,
      el(
        "fieldset",
        { class: "write-settings" },
        el("legend", { text: "写操作" }),
        el("label", { class: "check" }, allowOnline, el("span", { text: "允许对在线角色写入（锁定、解锁）" })),
        el("p", { class: "banner banner-warn small", text: `风险：${ONLINE_RISK}打开时需要再次确认。` }),
      ),
      errorHost,
      el("div", { class: "form-actions" }, saveButton),
    );
  }

  function renderResets() {
    const items = SECTIONS.map((section) =>
      button(`重置${section.label}`, async (e) => {
        const node = e.currentTarget;
        const ok = await confirmDialog({
          title: `重置${section.label}`,
          body: ["恢复为默认值。重置前的设置文件会自动备份。"],
          confirmText: "重置",
          danger: section.value === "all",
        });
        if (!ok) return;
        await ctx.run(node, async () => {
          await api.post("/settings/reset", { section: section.value });
          toast(`已重置${section.label}。`, "ok");
          await ctx.loadSettings();
        });
      }, { kind: section.value === "all" ? "danger" : "" }),
    );
    replace(
      resets,
      el("h2", { text: "数据目录" }),
      el("p", { class: "muted small", text: "规则、设置、备份与日志都保存在本机数据目录中。" }),
      button("打开数据目录", (e) => ctx.run(e.currentTarget, () => api.post("/settings/open-folder")), { iconName: "folder" }),
      el("h2", { text: "按区块重置" }),
      el("div", { class: "button-row" }, ...items),
    );
  }

  let stateKey = "";
  ctx.onChange((change) => {
    if (change === "settings") {
      render();
    } else if (change === "state") {
      const catalog = store.state?.catalog;
      const key = JSON.stringify([catalog?.languages, catalog?.language, store.state?.offline]);
      if (key !== stateKey && !form.contains(document.activeElement)) {
        stateKey = key;
        render();
      }
    }
  });
  render();
  renderResets();
  return { show: () => ctx.loadSettings() };
}
