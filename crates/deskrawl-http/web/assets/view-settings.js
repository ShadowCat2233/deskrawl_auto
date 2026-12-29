// 设置页：语言、监控、网络、写操作、窗口与托盘、老板键、更新、数据目录、按区块重置。

import { ApiError } from "./api.js";
import { hasQuickConsent, setQuickConsent } from "./consent.js";
import { button, confirmDialog, el, field, replace, toast } from "./dom.js";
import {
  MONITOR_MAX,
  MONITOR_MIN,
  captureText,
  errorSummary,
  repositoryValid,
  shellLines,
  updateActions,
  updateStatusText,
} from "./logic.js";

const SECTIONS = [
  { value: "language", label: "语言" },
  { value: "monitor", label: "自动刷新" },
  { value: "network", label: "网络" },
  { value: "adapt", label: "适配包来源" },
  { value: "window", label: "窗口（位置、大小与托盘）" },
  { value: "hotkeys", label: "老板键" },
  { value: "writes", label: "写操作" },
  { value: "update", label: "更新" },
  { value: "storage", label: "仓库分区" },
  { value: "all", label: "全部设置" },
];

const ONLINE_RISK = "在线存档由服务器保存，本地备份无法回滚。";

export function createSettings(ctx, root) {
  const { store, api } = ctx;
  const form = el("form", { class: "card settings", attrs: { "aria-label": "设置" } });
  const appearanceCard = el("section", { class: "card", attrs: { "aria-label": "界面颜色" } });
  const updateCard = el("section", { class: "card", attrs: { "aria-label": "更新" } });
  const resets = el("section", { class: "card" });
  const shellHost = el("div", { class: "muted small", attrs: { "aria-live": "polite" } });
  replace(root, el("div", { class: "settings-layout" }, form, el("div", { class: "stack" }, appearanceCard, updateCard, el("details", { class: "advanced-fold" }, el("summary", { text: "恢复默认设置与清理缓存" }), resets))));

  const MOODS = [
    { id: "obsidian", label: "暗曜金（推荐）", swatch: "mood-swatch-obsidian" },
    { id: "light", label: "清透浅色", swatch: "mood-swatch-light" },
  ];

  function renderAppearance() {
    const current = ctx.getUiMood ? ctx.getUiMood() : "obsidian";
    replace(
      appearanceCard,
      el("h2", { text: "界面外观" }),
      el("p", { class: "muted small", text: "切换深色游戏主题或浅色模式，只在本机生效。" }),
      el(
        "div",
        { class: "mood-switcher", attrs: { role: "group", "aria-label": "浅色光感预设" } },
        ...MOODS.map((m) =>
          el(
            "button",
            {
              type: "button",
              class: "mood-option",
              attrs: { "aria-pressed": current === m.id ? "true" : "false" },
              on: { click: () => ctx.setUiMood?.(m.id) },
            },
            el("span", { class: ["mood-swatch", m.swatch], attrs: { "aria-hidden": "true" } }),
            el("span", { text: m.label }),
          ),
        ),
      ),
    );
  }

  function renderShell() {
    replace(shellHost, ...shellLines(store.state?.shell).map((text) => el("p", { text })));
  }

  function renderUpdate() {
    const update = store.update;
    if (!update) {
      replace(updateCard, el("h2", { text: "更新" }), el("p", { class: "muted", text: "正在读取更新状态……" }));
      return;
    }
    const actions = updateActions(update, store.state?.offline === true);
    const check = button(
      "检查更新",
      (e) =>
        ctx.run(e.currentTarget, async () => {
          store.update = await api.post("/update/check");
          renderUpdate();
        }),
      { iconName: "refresh", disabled: !actions.canCheck },
    );
    const install = button(
      "安装并重新启动",
      async (e) => {
        const node = e.currentTarget;
        const ok = await confirmDialog({
          title: `安装 ${update.available?.version ?? ""}`,
          body: [
            "下载后先验证发布签名与 SHA-256，任何一步失败都不会替换文件。",
            "安装成功后助手会以相同参数重新启动，未保存的规则草稿会丢失。请确认手头的工作已经保存。",
          ],
          confirmText: "已保存，安装并重新启动",
        });
        if (!ok) return;
        await ctx.run(node, () => api.post("/update/install", { saved: true }));
      },
      { kind: "primary", disabled: !actions.canInstall },
    );
    const available = update.available;
    replace(
      updateCard,
      el("h2", { text: "更新" }),
      el(
        "dl",
        { class: "facts" },
        el("dt", { text: "当前版本" }),
        el("dd", { text: update.current }),
        el("dt", { text: "状态" }),
        el("dd", { text: updateStatusText(update.status) }),
        el("dt", { text: "上次检查" }),
        el("dd", { text: update.last_check ?? "尚未检查" }),
      ),
      update.message
        ? el("p", { class: update.status === "failed" ? "banner banner-error small" : "muted small", text: update.message })
        : null,
      available
        ? el(
            "div",
            { class: "update-notes" },
            el("p", { text: `新版本 ${available.version}${available.published_at ? `（发布于 ${available.published_at}）` : ""}` }),
            available.notes ? el("pre", { class: "notes", text: available.notes }) : null,
          )
        : null,
      actions.reason ? el("p", { class: "muted small", text: actions.reason }) : null,
      el("div", { class: "button-row" }, check, install),
    );
  }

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
    const autoLockNew = el("input", { type: "checkbox", checked: settings.monitor.auto_lock_new === true });
    const network = el("input", { type: "checkbox", checked: settings.network.enabled });
    const wasOnline = settings.writes?.allow_online === true;
    const quickConsentCb = el("input", {
      type: "checkbox",
      checked: hasQuickConsent(),
      on: {
        change: (e) => {
          setQuickConsent(e.currentTarget.checked);
          toast(
            e.currentTarget.checked
              ? "已开启快捷授权：后续自动操作不再反复弹窗确认。"
              : "已恢复每次操作前弹窗确认。",
            "ok",
          );
        },
      },
    });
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
    const closeToTray = el("input", { type: "checkbox", checked: settings.window?.close_to_tray === true });
    const hotkey = el("input", {
      type: "text",
      value: settings.hotkeys?.toggle_window ?? "",
      placeholder: "例如 Ctrl+Alt+D；留空表示不注册",
      attrs: { autocomplete: "off", spellcheck: "false" },
    });
    const captureStatus = el("p", { class: "hint", attrs: { "aria-live": "polite" } });
    const record = button(
      "录制组合键",
      (e) =>
        ctx.run(e.currentTarget, async () => {
          captureStatus.textContent = "请在 10 秒内按下组合键（至少一个修饰键），按 Esc 取消……";
          try {
            const result = await api.post("/window/hotkey-capture");
            if (result.hotkey) {
              hotkey.value = result.hotkey;
            }
            captureStatus.textContent = captureText(result);
          } catch (err) {
            captureStatus.textContent = err instanceof ApiError ? errorSummary(err.info) : String(err);
          }
        }),
      { disabled: store.state?.shell?.window === false },
    );
    const clearHotkey = button("清除", () => {
      hotkey.value = "";
      captureStatus.textContent = "已清除，保存设置后生效。";
    });
    const repository = el("input", {
      type: "text",
      value: settings.update?.repository ?? "",
      placeholder: "owner/name；留空表示不检查更新",
      attrs: { autocomplete: "off", spellcheck: "false" },
    });
    const autoCheck = el("input", { type: "checkbox", checked: settings.update?.auto_check === true });
    const errorHost = el("div");
    const saveButton = el("button", { type: "submit", class: "btn btn-primary", text: "保存设置" });
    form.onsubmit = async (event) => {
      event.preventDefault();
      const seconds = Number(interval.value);
      if (!Number.isInteger(seconds) || seconds < MONITOR_MIN || seconds > MONITOR_MAX) {
        replace(errorHost, el("p", { class: "error-title", text: `刷新间隔应为 ${MONITOR_MIN}–${MONITOR_MAX} 秒的整数。` }));
        return;
      }
      const repo = repository.value.trim();
      if (!repositoryValid(repo)) {
        replace(errorHost, el("p", { class: "error-title", text: "更新仓库应为 GitHub 的 owner/name，或留空。" }));
        return;
      }
      replace(errorHost);
      const next = {
        ...settings,
        language: language.value || null,
        monitor: { enabled: monitorOn.checked, interval_secs: seconds, auto_lock_new: autoLockNew.checked },
        network: { enabled: network.checked },
        writes: { ...settings.writes, allow_online: allowOnline.checked },
        window: { ...settings.window, close_to_tray: closeToTray.checked },
        hotkeys: { ...settings.hotkeys, toggle_window: hotkey.value.trim() || null },
        update: { ...settings.update, repository: repo, auto_check: autoCheck.checked },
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
      el("label", { class: "check" }, monitorOn, el("span", { text: "自动刷新背包" })),
      field("刷新间隔（秒）", interval, `${MONITOR_MIN}–${MONITOR_MAX} 秒；开启持续监控时也按此间隔刷新`),
      el("label", { class: "check" }, autoLockNew, el("span", { text: "持续监控：新获得的装备命中已启用规则时自动锁定（默认关闭）" })),
      el("label", { class: "check" }, network, el("span", { text: "允许联网（关闭后禁止一切远程请求）" })),
      store.state?.offline && settings.network.enabled
        ? el("p", { class: "muted small", text: "本次以 --offline 启动，联网已被命令行禁止。" })
        : null,
      el(
        "fieldset",
        { class: "write-settings" },
        el("legend", { text: "操作权限与快捷授权" }),
        el("label", { class: "check" }, quickConsentCb, el("span", { text: "开启快捷授权（记住风险确认，后续挂机/锁装备/合成/搬运不再反复弹窗）" })),
        el("label", { class: "check" }, allowOnline, el("span", { text: "允许对在线角色操作（锁定、搬运、自动挂机）" })),
        el("p", { class: "banner banner-warn small", text: `提示：${ONLINE_RISK}` }),
      ),
      el(
        "fieldset",
        { class: "shell-settings" },
        el("legend", { text: "窗口与托盘" }),
        el("label", { class: "check" }, closeToTray, el("span", { text: "关闭窗口时隐藏到托盘（从托盘菜单“退出”结束程序）" })),
        field("老板键（显示/隐藏窗口）", hotkey, "格式如 Ctrl+Alt+D，至少包含一个修饰键（Ctrl、Alt、Shift、Win）。"),
        el("div", { class: "button-row" }, record, clearHotkey),
        captureStatus,
        shellHost,
      ),
      el(
        "fieldset",
        { class: "update-settings" },
        el("legend", { text: "更新" }),
        field("更新仓库（GitHub）", repository, "默认留空：不检查更新，也不发出任何请求。"),
        el("label", { class: "check" }, autoCheck, el("span", { text: "自动检查更新（启动 30 秒后一次，之后每 24 小时一次）" })),
      ),
      errorHost,
      el("div", { class: "form-actions" }, saveButton),
    );
    renderShell();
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
      el("div", { class: "button-row" },
        button("打开数据目录", (e) => ctx.run(e.currentTarget, () => api.post("/settings/open-folder")), { iconName: "folder" }),
        button(
          "清理界面缓存",
          async (e) => {
            const node = e.currentTarget;
            const ok = await confirmDialog({
              title: "清理界面缓存",
              body: [
                "仅清理主窗口内置 WebView2 的磁盘 HTTP 缓存与 CacheStorage。",
                "绝不会删除 Cookie、Steam 登录凭证、规则、设置、备份或日志。",
              ],
              confirmText: "清理缓存",
            });
            if (!ok) return;
            await ctx.run(node, async () => {
              const res = await api.post("/settings/clear-cache", { confirm: true });
              toast(`已清理界面缓存（${res?.cleared ?? 0} 个目录）。`, "ok");
            });
          },
          { kind: "ghost", disabled: store.state?.shell?.window === false },
        ),
      ),
      el("h2", { text: "按区块重置" }),
      el("div", { class: "button-row" }, ...items),
    );
  }

  let stateKey = "";
  ctx.onChange((change) => {
    if (change === "settings") {
      render();
    } else if (change === "update") {
      renderUpdate();
    } else if (change === "mood") {
      renderAppearance();
    } else if (change === "state") {
      const catalog = store.state?.catalog;
      const key = JSON.stringify([catalog?.languages, catalog?.language, store.state?.offline]);
      if (key !== stateKey && !form.contains(document.activeElement)) {
        stateKey = key;
        render();
      }
      renderShell();
      renderUpdate();
    }
  });
  render();
  renderAppearance();
  renderUpdate();
  renderResets();
  return {
    show: () => {
      ctx.loadSettings();
      ctx.loadUpdate();
    },
  };
}
