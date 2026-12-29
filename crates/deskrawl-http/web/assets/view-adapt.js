// 适配页：当前来源、校验步骤、来源管理与信任库。

import { ApiError } from "./api.js";
import { button, confirmDialog, el, field, replace, toast } from "./dom.js";
import { formatTime } from "./logic.js";

const STEP_TEXT = { passed: "通过", skipped: "跳过", failed: "失败" };

export function createAdapt(ctx, root) {
  const { store, api } = ctx;
  let adapt = null;
  let trust = null;

  const current = el("section", { class: "card" });
  const sources = el("section", { class: "card" });
  const trustHost = el("section", { class: "card" });
  replace(root, el("div", { class: "adapt-layout" }, current, sources, trustHost));

  async function load() {
    try {
      [adapt, trust] = await Promise.all([api.get("/adapt"), api.get("/adapt/trust")]);
    } catch (err) {
      ctx.reportError(err);
    }
    render();
  }

  function renderCurrent() {
    if (!adapt) {
      replace(current, el("p", { class: "muted", text: "正在读取……" }));
      return;
    }
    const pkg = adapt.package;
    const facts = el("dl", { class: "facts" });
    const add = (k, v) => facts.append(el("dt", { text: k }), el("dd", { text: v }));
    if (pkg) {
      add("来源", "适配包");
      add("包 ID", pkg.id);
      add("修订", String(pkg.revision));
      add("签名者", pkg.signer.length ? pkg.signer.join("、") : "—");
      add("位置", pkg.source);
      add("运行时核对", pkg.runtime_verified ? "已通过" : "连接游戏时执行");
    } else {
      add("来源", "本机生成（由本机游戏文件生成布局）");
    }
    const steps = el("table", { class: "table" }, el("thead", {}, el("tr", {}, el("th", { text: "步骤" }), el("th", { text: "名称" }), el("th", { text: "结果" }), el("th", { text: "说明" }))));
    const body = el("tbody");
    for (const step of adapt.steps ?? []) {
      body.append(
        el(
          "tr",
          {},
          el("td", { text: String(step.number) }),
          el("td", { text: step.title }),
          el("td", {}, el("span", { class: "tag", data: { step: step.status }, text: STEP_TEXT[step.status] ?? step.status })),
          el("td", { class: "small", text: step.detail }),
        ),
      );
    }
    steps.append(body);
    replace(
      current,
      el("h2", { text: "当前适配" }),
      facts,
      adapt.message ? el("p", { class: "banner banner-warn", text: adapt.message }) : null,
      pkg
        ? button("卸载适配包，回到本机生成", (e) =>
            ctx.run(e.currentTarget, async () => {
              adapt = await api.post("/adapt", { action: "unload" });
              toast("已卸载适配包。", "ok");
              await load();
            }),
          )
        : null,
      adapt.has_previous
        ? el(
            "div",
            { class: "button-row" },
            button(
              `回退上一套适配包（${adapt.previous?.id ?? ""} 修订 ${adapt.previous?.revision ?? ""}）`,
              (e) =>
                ctx.run(e.currentTarget, async () => {
                  adapt = await api.post("/adapt", { action: "rollback" });
                  toast("已回退上一套适配包。", "ok");
                  await load();
                }),
              { title: "与当前包互换，不联网、不重新校验" },
            ),
          )
        : null,
      el("h3", { text: adapt.checked_source ? `最近一次校验：${adapt.checked_source}` : "校验步骤" }),
      adapt.steps?.length ? el("div", { class: "table-wrap" }, steps) : el("p", { class: "muted", text: "还没有校验过适配包。" }),
    );
  }

  async function startAdapt(node, action, source) {
    await ctx.run(node, async () => {
      await api.post("/adapt", { action, source });
      toast(action === "load" ? "开始加载适配包……" : "开始校验适配包……", "info");
    });
  }

  async function saveSources(node, next) {
    const settings = store.settings;
    if (!settings) return;
    const body = {
      settings: { ...settings.settings, adapt: { ...settings.settings.adapt, sources: next } },
      expected_revision: settings.revision,
    };
    await ctx.run(node, async () => {
      try {
        await api.post("/settings", body);
      } catch (err) {
        if (err instanceof ApiError && err.info.code === "conflict") {
          toast("设置已在别处被修改，已重新读取。", "error");
        } else {
          throw err;
        }
      } finally {
        await ctx.loadSettings();
        await load();
      }
    });
  }

  async function saveAdaptSettings(node, patch) {
    const settings = store.settings;
    if (!settings) return;
    const body = {
      settings: { ...settings.settings, adapt: { ...settings.settings.adapt, ...patch } },
      expected_revision: settings.revision,
    };
    await ctx.run(node, async () => {
      try {
        await api.post("/settings", body);
      } catch (err) {
        if (err instanceof ApiError && err.info.code === "conflict") {
          toast("设置已在别处被修改，已重新读取。", "error");
        } else {
          throw err;
        }
      } finally {
        await ctx.loadSettings();
        await load();
      }
    });
  }

  function renderSources() {
    const list = adapt?.sources ?? store.settings?.settings?.adapt?.sources ?? [];
    const offline = store.state?.offline;
    const autoCb = el("input", { type: "checkbox" });
    autoCb.checked = store.settings?.settings?.adapt?.auto_check === true;
    autoCb.addEventListener("change", (e) => saveAdaptSettings(e.target, { auto_check: e.target.checked }));
    const input = el("input", { type: "text", placeholder: "file:… / dir:… / https://…", attrs: { "aria-describedby": "source-hint" } });
    const items = el("ul", { class: "source-list" });
    list.forEach((source, index) => {
      const remote = source.startsWith("https:");
      items.append(
        el(
          "li",
          {},
          el("code", { text: source }),
          button("校验", (e) => startAdapt(e.currentTarget, "verify", source), { disabled: remote && offline }),
          button("加载", (e) => startAdapt(e.currentTarget, "load", source), { kind: "primary", disabled: remote && offline }),
          button(`移除来源 ${source}`, (e) => saveSources(e.currentTarget, list.filter((_, i) => i !== index)), {
            iconName: "trash",
            iconOnly: true,
            kind: "danger-ghost",
          }),
        ),
      );
    });
    replace(
      sources,
      el("h2", { text: "适配包来源" }),
      el("p", { class: "muted small", id: "source-hint", text: "来源格式：file:<zip 路径>、dir:<目录>、https://<地址>。默认没有来源，程序不会联网。" }),
      offline ? el("p", { class: "banner", text: "当前处于离线模式，https: 来源不可用。" }) : null,
      list.length ? items : el("p", { class: "muted", text: "没有保存的来源。" }),
      el(
        "label",
        { class: "check" },
        autoCb,
        el("span", { text: "自动检查并加载最新适配包（启动 30 秒后及每 5 分钟检查首个来源；默认关闭）" }),
      ),
      el(
        "div",
        { class: "form-row" },
        field("来源", input),
        button("保存来源", (e) => {
          const value = input.value.trim();
          if (!value) return;
          saveSources(e.currentTarget, [...list, value]);
        }),
        button("只校验一次", (e) => input.value.trim() && startAdapt(e.currentTarget, "verify", input.value.trim())),
      ),
    );
  }

  function renderTrust() {
    const keys = trust?.keys ?? [];
    const table = el("table", { class: "table" }, el("thead", {}, el("tr", {}, el("th", { text: "ID" }), el("th", { text: "说明" }), el("th", { text: "公钥" }), el("th", { text: "加入时间" }), el("th", { text: "" }))));
    const body = el("tbody");
    for (const key of keys) {
      body.append(
        el(
          "tr",
          {},
          el("td", { text: key.id }),
          el("td", { text: key.label || "—" }),
          el("td", {}, el("code", { class: "small", text: key.public_key })),
          el("td", { class: "small", text: formatTime(key.added_at) }),
          el(
            "td",
            {},
            button(`删除公钥 ${key.id}`, async (e) => {
              const node = e.currentTarget;
              const ok = await confirmDialog({
                title: "删除信任的公钥",
                body: [`删除后，由“${key.id}”签名的适配包将不再被信任。`],
                confirmText: "删除",
                danger: true,
              });
              if (!ok) return;
              await ctx.run(node, async () => {
                trust = await api.post("/adapt/trust", { action: "remove", id: key.id, confirm: true });
                toast(`已删除公钥 ${key.id}。`, "ok");
                renderTrust();
              });
            }, { iconName: "trash", iconOnly: true, kind: "danger-ghost" }),
          ),
        ),
      );
    }
    table.append(body);
    const id = el("input", { type: "text", maxLength: 64 });
    const label = el("input", { type: "text", maxLength: 64 });
    const publicKey = el("input", { type: "text", placeholder: "32 字节公钥的 base64" });
    const add = button("添加公钥", async (e) => {
      const node = e.currentTarget;
      const entry = { id: id.value.trim(), label: label.value.trim(), public_key: publicKey.value.trim() };
      if (!entry.id || !entry.public_key) {
        toast("请填写 ID 与公钥。", "error");
        return;
      }
      const ok = await confirmDialog({
        title: "确认信任这个公钥？",
        body: [
          "被信任的公钥签名的适配包可以被加载。只添加你确认来源可靠的公钥。",
          el("dl", { class: "facts" }, el("dt", { text: "ID" }), el("dd", { text: entry.id }), el("dt", { text: "说明" }), el("dd", { text: entry.label || "—" }), el("dt", { text: "公钥" }), el("dd", {}, el("code", { text: entry.public_key }))),
        ],
        confirmText: "确认添加",
      });
      if (!ok) return;
      await ctx.run(node, async () => {
        trust = await api.post("/adapt/trust", { action: "add", ...entry, confirm: true });
        toast(`已添加公钥 ${entry.id}。`, "ok");
        renderTrust();
      });
    }, { iconName: "plus" });
    replace(
      trustHost,
      el("h2", { text: "信任库" }),
      keys.length ? el("div", { class: "table-wrap" }, table) : el("p", { class: "muted", text: "信任库为空。" }),
      el("h3", { text: "添加公钥" }),
      el("div", { class: "form-row" }, field("ID", id), field("说明", label), field("公钥", publicKey), add),
    );
  }

  function render() {
    renderCurrent();
    renderSources();
    renderTrust();
  }

  ctx.onChange((change) => {
    if (change === "operation" && !root.hidden) {
      load();
    }
  });
  render();
  return { show: load };
}
