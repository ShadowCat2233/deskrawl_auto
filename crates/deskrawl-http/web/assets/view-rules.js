// 规则页：规则列表（排序、启用、有效性）、编辑器、预览、词条容量、导入导出。

import { ApiError } from "./api.js";
import { enableOnlineWrites } from "./consent.js";
import { EQUIP_OWNERS } from "./logic.js";
import { RULE_TEMPLATES, buildRuleFromTemplate, buildStarterRules, existingTemplateIds } from "./presets.js";
import { button, confirmDialog, el, field, icon, replace, select, toast } from "./dom.js";
import {
  ACTIONS,
  CAPACITY_MAX,
  CAPACITY_MIN,
  CONTAINERS,
  MAX_STATS,
  OPS,
  actionText,
  capacityFromInputs,
  clampHits,
  conditionText,
  draftFromRule,
  emptyRule,
  equipOwnerText,
  enumOptions,
  errorSummary,
  labelOf,
  lockPlan,
  moveItem,
  namedText,
  newRuleId,
  observedCapacity,
  outcomeText,
  ruleFromDraft,
  slotName,
  slotRarity,
} from "./logic.js";
import { previewThenApply } from "./writes.js";

const TRI = [
  { value: "", label: "不限" },
  { value: "true", label: "是" },
  { value: "false", label: "否" },
];

const CONTAINER_TEXT = { inventory: "背包", storage: "仓库" };

export function createRules(ctx, root) {
  const { store, api } = ctx;
  let draft = null;
  let isNew = false;
  let editorErrors = null;
  let previewResult = null;
  let pageErrors = null;

  const messages = el("div", { class: "messages", attrs: { "aria-live": "polite" } });
  const templatesHost = el("section", { class: "card template-card", attrs: { "aria-label": "常用推荐模板" } });
  const listHost = el("section", { class: "card rule-list-host", attrs: { "aria-label": "规则列表" } });
  const capacityHost = el("div", { class: "capacity-host" });
  const planHost = el("section", { class: "card plan-host", attrs: { "aria-label": "锁定计划" } });
  const editorHost = el("div", { class: "editor-host" });
  const importMode = select(
    [
      { value: "append", label: "追加" },
      { value: "replace", label: "替换全部" },
    ],
    "append",
  );
  const starterButton = button("添加推荐保护规则", (e) => applyTemplates(e.currentTarget, null), { iconName: "sparkles" });
  const importFile = el("input", { type: "file", accept: ".json,application/json" });

  replace(
    root,
    el(
      "div",
      { class: "toolbar toolbar-card rules-toolbar" },
      starterButton,
      button("自定义规则", () => openEditor(null), { iconName: "plus" }),
      el(
        "details",
        { class: "advanced-fold toolbar-fold" },
        el("summary", { text: "导入 / 导出规则文件" }),
        el(
          "div",
          { class: "toolbar" },
          button("导出 JSON", exportRules, { iconName: "download" }),
          field("导入文件", importFile),
          field("导入方式", importMode),
          button("导入", (e) => importRules(e.currentTarget), { iconName: "upload" }),
        ),
      ),
    ),
    templatesHost,
    messages,
    el(
      "div",
      { class: "rules-layout" },
      el("div", { class: "rules-side" }, planHost, listHost, el("details", { class: "advanced-fold" }, el("summary", { text: "高级词条限制" }), capacityHost)),
      editorHost,
    ),
  );

  async function applyTemplates(node, singleId) {
    const existing = existingTemplateIds(store.rules?.document);
    const rulesToAdd = singleId
      ? (() => {
          if (existing.has(singleId)) return [];
          const built = buildRuleFromTemplate(singleId, store.catalog);
          return built ? [built] : [];
        })()
      : buildStarterRules(store.catalog, existing);
    if (!rulesToAdd.length) {
      toast(singleId ? "该模板已添加或当前物品目录不支持。" : "推荐新手规则已全部添加。", "info");
      return;
    }
    const result = await mutate(node, "/rules/import", {
      mode: "append",
      document: { schema: 1, affix_capacity: {}, rules: rulesToAdd },
    });
    if (result) {
      toast(`已添加 ${result.imported ?? rulesToAdd.length} 条保留规则，并自动更新保护预览。`, "ok");
    }
  }

  function renderTemplates() {
    const existing = existingTemplateIds(store.rules?.document);
    starterButton.disabled = !buildStarterRules(store.catalog, [...existing]).length;
    const cards = RULE_TEMPLATES.map((tpl) => {
      const added = existing.has(tpl.id);
      return el(
        "div",
        { class: ["template-item", added && "is-added"] },
        el(
          "div",
          { class: "template-item-head" },
          el("strong", { text: tpl.name }),
          el("span", { class: added ? "badge-pill badge-pill-ok" : "badge", text: added ? "已添加" : tpl.tag }),
        ),
        el("p", { class: "muted small", text: tpl.summary }),
        button(added ? "已添加" : "一键添加", (e) => applyTemplates(e.currentTarget, tpl.id), {
          kind: added ? "ghost" : "primary",
          disabled: added || !tpl.build(store.catalog),
        }),
      );
    });
    replace(
      templatesHost,
      el(
        "div",
        { class: "template-head" },
        el("h2", { text: "常用保护模板（点一下直接套用）" }),
        el("span", { class: "muted small", text: "不会删除原有规则，套用后可在下方继续微调" }),
      ),
      el("div", { class: "template-grid" }, ...cards),
    );
  }

  function enums(kind) {
    return store.catalog?.enums?.[kind] ?? [];
  }

  function revision() {
    return store.rules?.revision ?? "";
  }

  function errorList(info) {
    if (!info) return null;
    const box = el("div", { class: "error-box", attrs: { role: "alert" } }, el("p", { class: "error-title", text: errorSummary(info) }));
    if (info.errors.length) {
      const list = el("ul", { class: "error-list" });
      for (const error of info.errors) {
        list.append(
          el("li", {}, el("span", { class: "error-where", text: error.where }), el("span", { text: error.message }), el("code", { class: "muted small", text: error.path })),
        );
      }
      box.append(list);
    }
    return box;
  }

  async function afterChange() {
    await ctx.loadRules();
    if (ctx.connected()) {
      ctx.loadSnapshot();
    }
  }

  async function mutate(node, path, body, onError) {
    if (node) node.disabled = true;
    try {
      const result = await api.post(path, { ...body, expected_revision: revision() });
      await afterChange();
      return result;
    } catch (err) {
      if (err instanceof ApiError) {
        if (err.info.code === "conflict") {
          toast("规则已在别处被修改，已重新读取。", "error");
          await ctx.loadRules();
        } else if (onError) {
          onError(err.info);
        } else {
          ctx.reportError(err);
        }
      } else {
        ctx.reportError(err);
      }
      return undefined;
    } finally {
      if (node) node.disabled = false;
    }
  }

  // ---- 列表 ----

  function renderList() {
    const doc = store.rules?.document;
    const rules = doc?.rules ?? [];
    const status = new Map((store.rules?.status ?? []).map((s) => [s.id, s]));
    const heading = el("h2", { text: `规则（${rules.length}）` });
    if (store.rules?.document_status && store.rules.document_status !== "ok") {
      heading.append(el("span", { class: "tag tag-bad", text: "文件异常" }));
    }
    if (!rules.length) {
      replace(listHost, heading, el("p", { class: "muted", text: "还没有规则。可直接在上方点“添加推荐保护规则”或“一键添加”常用模板，也可点“新建规则”自定义。" }));
      return;
    }
    const list = el("ol", { class: "rule-list" });
    rules.forEach((rule, index) => {
      const st = status.get(rule.id);
      const validity =
        st?.valid === true
          ? el("span", { class: "tag tag-ok", text: "有效" })
          : st?.valid === false
            ? el("span", { class: "tag tag-bad", text: "无效" })
            : el("span", { class: "tag", text: "未校验", title: "连接游戏后才能检查名称是否有效" });
      const toggle = el("input", {
        type: "checkbox",
        checked: rule.enabled,
        attrs: { "aria-label": `启用 ${rule.name}` },
        on: {
          change: (e) => mutate(e.target, "/rules/save", { rule: { ...rule, enabled: e.target.checked } }),
        },
      });
      const ids = rules.map((r) => r.id);
      const item = el(
        "li",
        { class: ["rule-item", draft?.id === rule.id && "is-editing", !rule.enabled && "is-disabled"] },
        el(
          "div",
          { class: "rule-order" },
          button(`上移 ${rule.name}`, (e) => mutate(e.currentTarget, "/rules/reorder", { ids: moveItem(ids, index, -1) }), {
            iconName: "up",
            iconOnly: true,
            disabled: index === 0,
          }),
          button(`下移 ${rule.name}`, (e) => mutate(e.currentTarget, "/rules/reorder", { ids: moveItem(ids, index, 1) }), {
            iconName: "down",
            iconOnly: true,
            disabled: index === rules.length - 1,
          }),
        ),
        el("label", { class: "switch", title: "启用" }, toggle, el("span", { class: "switch-track", attrs: { "aria-hidden": "true" } })),
        el(
          "div",
          { class: "rule-main" },
          el("p", { class: "rule-name" }, el("span", { text: `${index + 1}. ${rule.name}` }), validity),
          el("p", { class: "muted small", text: ruleSummary(rule) }),
          st?.errors?.length
            ? el("ul", { class: "error-list small" }, ...st.errors.map((e) => el("li", { text: `${e.path}：${e.message}` })))
            : null,
        ),
        el(
          "div",
          { class: "rule-actions" },
          button(`编辑 ${rule.name}`, () => openEditor(rule), { iconName: "edit", iconOnly: true }),
          button(`删除 ${rule.name}`, (e) => deleteRule(e.currentTarget, rule), { iconName: "trash", iconOnly: true, kind: "danger-ghost" }),
        ),
      );
      list.append(item);
    });
    replace(listHost, heading, list);
  }

  function ruleSummary(rule) {
    const parts = [actionText(rule.action)];
    const f = rule.filter;
    if (f.rarities.length) parts.push(`品质：${f.rarities.map((n) => labelOf(enums("rarity"), n)).join("、")}`);
    if (f.item_types.length) parts.push(`类型：${f.item_types.map((n) => labelOf(enums("item_type"), n)).join("、")}`);
    if (f.equip_slots.length) parts.push(`部位：${f.equip_slots.map((n) => labelOf(enums("equip_slot"), n)).join("、")}`);
    if (f.equip_owner) parts.push(`归属：${equipOwnerText(f.equip_owner)}`);
    if (rule.stats.length) {
      const stats = rule.stats.map((s) => conditionText(s, labelOf(enums("stat"), s.stat)));
      parts.push(`${stats.join("；")}（至少 ${rule.min_hits} 条）`);
    }
    return parts.join(" · ");
  }

  async function deleteRule(node, rule) {
    const ok = await confirmDialog({
      title: "删除规则",
      body: [`确定删除规则“${rule.name}”吗？删除前的文件会自动备份。`],
      confirmText: "删除",
      danger: true,
    });
    if (!ok) return;
    const result = await mutate(node, "/rules/delete", { ids: [rule.id] });
    if (result) {
      toast(`已删除规则“${rule.name}”。`, "ok");
      if (draft?.id === rule.id) closeEditor();
    }
  }

  // ---- 词条容量 ----

  let observedCells = {};

  function updateObserved() {
    const observed = observedCapacity(store.snapshot?.preview?.slots);
    for (const [name, cell] of Object.entries(observedCells)) {
      cell.textContent = observed[name] === undefined ? "—" : String(observed[name]);
    }
  }

  function renderCapacity() {
    const doc = store.rules?.document;
    if (!doc) {
      replace(capacityHost);
      return;
    }
    const current = doc.affix_capacity ?? {};
    const rarities = enumOptions(enums("rarity"), Object.keys(current));
    const inputs = {};
    observedCells = {};
    const table = el("table", { class: "table" }, el("thead", {}, el("tr", {}, el("th", { text: "品质" }), el("th", { text: "最多词条数" }), el("th", { text: "快照中见到" }))));
    const body = el("tbody");
    for (const rarity of rarities) {
      const input = el("input", {
        type: "number",
        min: CAPACITY_MIN,
        max: CAPACITY_MAX,
        step: 1,
        value: current[rarity.name] ?? "",
        placeholder: "不限",
        attrs: { "aria-label": `${rarity.label} 最多词条数` },
      });
      inputs[rarity.name] = input;
      observedCells[rarity.name] = el("td", { class: "muted" });
      body.append(el("tr", {}, el("td", { text: rarity.label }), el("td", {}, input), observedCells[rarity.name]));
    }
    table.append(body);
    updateObserved();
    const errorHost = el("div");
    const save = button(
      "保存词条容量",
      async (e) => {
        const values = Object.fromEntries(Object.entries(inputs).map(([k, v]) => [k, v.value]));
        const { capacity, invalid } = capacityFromInputs(values);
        if (invalid.length) {
          replace(errorHost, el("p", { class: "error-title", text: `容量应为 ${CAPACITY_MIN}–${CAPACITY_MAX} 的整数：${invalid.map((n) => labelOf(enums("rarity"), n)).join("、")}` }));
          return;
        }
        const result = await mutate(e.currentTarget, "/rules/capacity", { affix_capacity: capacity }, (info) => replace(errorHost, errorList(info)));
        if (result) {
          replace(errorHost);
          toast("词条容量已保存。", "ok");
        }
      },
      { kind: "primary" },
    );
    replace(
      capacityHost,
      el(
        "details",
        { class: "card", open: Object.keys(current).length > 0 },
        el("summary", { text: "词条容量（用于检查命中数量能否达成）" }),
        el("p", { class: "muted small", text: "给品质设置装备最多能有几条词条。规则限定了品质且这些品质都设置了容量时，保存规则会检查“命中数量”能否达成。保存时会重新校验全部规则。" }),
        rarities.length ? table : el("p", { class: "muted", text: "连接游戏后显示品质列表。" }),
        errorHost,
        rarities.length ? save : null,
      ),
    );
  }

  // ---- 编辑器 ----

  function openEditor(rule) {
    isNew = !rule;
    draft = rule ? draftFromRule(rule) : emptyRule(newRuleId((store.rules?.document?.rules ?? []).map((r) => r.id)));
    editorErrors = null;
    previewResult = null;
    renderList();
    renderEditor();
    editorHost.querySelector("input")?.focus();
  }

  function closeEditor() {
    draft = null;
    editorErrors = null;
    previewResult = null;
    renderList();
    renderEditor();
  }

  function chipPicker(labelText, kind, values, onChange) {
    const options = enumOptions(enums(kind), values);
    const chips = el("div", { class: "chips" });
    for (const name of values) {
      const label = options.find((o) => o.name === name)?.label ?? name;
      chips.append(
        el(
          "span",
          { class: "chip" },
          el("span", { text: label }),
          button(`移除 ${label}`, () => onChange(values.filter((v) => v !== name)), { iconName: "close", iconOnly: true, kind: "ghost" }),
        ),
      );
    }
    if (!values.length) {
      chips.append(el("span", { class: "muted small", text: "不限" }));
    }
    const remaining = options.filter((o) => !values.includes(o.name));
    const adder = select(
      [{ value: "", label: remaining.length ? "添加…" : "没有可添加的选项" }, ...remaining.map((o) => ({ value: o.name, label: o.label }))],
      "",
      (value) => value && onChange([...values, value]),
      { "aria-label": `添加${labelText}` },
    );
    adder.disabled = remaining.length === 0;
    return el("fieldset", { class: "picker" }, el("legend", { text: labelText }), chips, adder);
  }

  function triField(labelText, value, onChange) {
    return field(
      labelText,
      select(TRI, value === null ? "" : String(value), (v) => onChange(v === "" ? null : v === "true")),
    );
  }

  function statRow(stat, index) {
    const statOptions = enumOptions(enums("stat"), stat.stat ? [stat.stat] : []);
    const kindOptions = enumOptions(enums("modifier_kind"), stat.kind ? [stat.kind] : []);
    const value2 =
      stat.op === "between"
        ? el("input", {
            type: "text",
            inputMode: "decimal",
            value: stat.value2 ?? "",
            attrs: { "aria-label": `条件 ${index + 1} 上限` },
            on: { input: (e) => (stat.value2 = e.target.value) },
          })
        : null;
    return el(
      "li",
      { class: "stat-row" },
      el("span", { class: "stat-index", text: `${index + 1}` }),
      select(
        [{ value: "", label: "选择属性" }, ...statOptions.map((o) => ({ value: o.name, label: o.label }))],
        stat.stat,
        (v) => (stat.stat = v),
        { "aria-label": `条件 ${index + 1} 属性` },
      ),
      select(
        [{ value: "", label: "任意数值类型" }, ...kindOptions.map((o) => ({ value: o.name, label: o.label }))],
        stat.kind ?? "",
        (v) => (stat.kind = v || null),
        { "aria-label": `条件 ${index + 1} 数值类型` },
      ),
      select(OPS, stat.op, (v) => {
        stat.op = v;
        if (v !== "between") delete stat.value2;
        renderEditor();
      }, { "aria-label": `条件 ${index + 1} 运算` }),
      el("input", {
        type: "text",
        inputMode: "decimal",
        value: stat.value ?? "",
        attrs: { "aria-label": stat.op === "between" ? `条件 ${index + 1} 下限` : `条件 ${index + 1} 数值` },
        on: { input: (e) => (stat.value = e.target.value) },
      }),
      value2 ? el("span", { class: "muted", text: "至" }) : null,
      value2,
      button(`删除条件 ${index + 1}`, () => {
        draft.stats.splice(index, 1);
        draft.min_hits = clampHits(draft.min_hits, draft.stats.length);
        renderEditor();
      }, { iconName: "trash", iconOnly: true, kind: "danger-ghost" }),
    );
  }

  function stepper() {
    const value = el("output", { class: "stepper-value", text: String(draft.min_hits), attrs: { "aria-live": "polite" } });
    const set = (n) => {
      draft.min_hits = clampHits(n, draft.stats.length);
      value.textContent = String(draft.min_hits);
      minus.disabled = draft.min_hits <= 0;
      plus.disabled = draft.min_hits >= draft.stats.length;
    };
    const minus = button("减少命中数量", () => set(draft.min_hits - 1), { iconName: "minus", iconOnly: true });
    const plus = button("增加命中数量", () => set(draft.min_hits + 1), { iconName: "plus", iconOnly: true });
    minus.disabled = draft.min_hits <= 0;
    plus.disabled = draft.min_hits >= draft.stats.length;
    return el(
      "div",
      { class: "field" },
      el("span", { class: "field-label", text: "命中数量（至少满足几条条件）" }),
      el("div", { class: "stepper", attrs: { role: "group", "aria-label": "命中数量" } }, minus, value, plus, el("span", { class: "muted small", text: `共 ${draft.stats.length} 条条件` })),
    );
  }

  function renderPreview() {
    if (!previewResult) return null;
    const preview = previewResult.preview;
    const hits = preview.slots.filter((s) => s.outcome !== "no_match");
    const list = el("ul", { class: "preview-list" });
    for (const slot of hits.slice(0, 200)) {
      list.append(
        el(
          "li",
          { data: { outcome: slot.outcome } },
          el("span", { class: "verdict", data: { verdict: slot.outcome }, text: outcomeText(slot.outcome) }),
          el("span", { text: slotName(slot) }),
          el("span", { class: "muted small", text: `${CONTAINER_TEXT[slot.container]} 第 ${slot.index + 1} 格 · ${namedText(slotRarity(slot))}` }),
        ),
      );
    }
    return el(
      "section",
      { class: "card" },
      el("h3", { text: "预览结果（未保存的草稿）" }),
      el("p", { text: `命中 ${preview.totals.matched} 格，未知 ${preview.totals.unknown} 格，未命中 ${preview.totals.no_match} 格。` }),
      hits.length ? list : el("p", { class: "muted", text: "当前快照中没有命中的格子。" }),
      hits.length > 200 ? el("p", { class: "muted small", text: `只列出前 200 格。` }) : null,
    );
  }

  function renderEditor() {
    if (!draft) {
      replace(
        editorHost,
        el("div", { class: "card empty-editor" }, icon("list", "icon-lg"), el("p", { text: "选择一条规则编辑，或新建规则。" })),
      );
      return;
    }
    const f = draft.filter;
    const rerender = (apply) => (value) => {
      apply(value);
      renderEditor();
    };
    const containerBoxes = el(
      "fieldset",
      { class: "picker" },
      el("legend", { text: "容器" }),
      ...CONTAINERS.map((c) =>
        el(
          "label",
          { class: "check" },
          el("input", {
            type: "checkbox",
            checked: f.containers.includes(c.value),
            on: {
              change: (e) => {
                f.containers = e.target.checked
                  ? CONTAINERS.map((x) => x.value).filter((v) => v === c.value || f.containers.includes(v))
                  : f.containers.filter((v) => v !== c.value);
              },
            },
          }),
          el("span", { text: c.label }),
        ),
      ),
      el("span", { class: "muted small", text: "都不选表示不限" }),
    );
    const stats = el("ol", { class: "stat-list" });
    draft.stats.forEach((stat, index) => stats.append(statRow(stat, index)));
    const addStat = button("添加条件", () => {
      draft.stats.push({ stat: "", kind: null, op: "gte", value: "" });
      if (draft.min_hits === 0) draft.min_hits = 1;
      renderEditor();
      stats.parentElement?.querySelector(".stat-row:last-child select")?.focus();
    }, { iconName: "plus", disabled: draft.stats.length >= MAX_STATS });
    const saveButton = button("保存", (e) => save(e.currentTarget), { kind: "primary" });
    const previewButton = button("预览", (e) => preview(e.currentTarget), { iconName: "eye" });
    if (!store.catalog) {
      previewButton.disabled = true;
      previewButton.title = "连接游戏后才能预览";
    }
    const form = el(
      "form",
      {
        class: "editor card",
        attrs: { "aria-label": "规则编辑器" },
        on: {
          submit: (e) => {
            e.preventDefault();
            save(saveButton);
          },
        },
      },
      el("h2", { text: isNew ? "新建规则" : "编辑规则" }),
      store.catalog ? null : el("p", { class: "banner banner-warn", text: "尚未连接游戏，下拉框中只有规则里已有的名称。连接后可选择全部选项。" }),
      el(
        "div",
        { class: "form-row" },
        field("名称", el("input", { type: "text", value: draft.name, maxLength: 64, required: true, on: { input: (e) => (draft.name = e.target.value) } })),
        field("编号", el("input", { type: "text", value: draft.id, readOnly: true })),
        field("动作", select(ACTIONS, draft.action, (v) => (draft.action = v))),
        el(
          "label",
          { class: "check" },
          el("input", { type: "checkbox", checked: draft.enabled, on: { change: (e) => (draft.enabled = e.target.checked) } }),
          el("span", { text: "启用" }),
        ),
      ),
      el("h3", { text: "筛选" }),
      el(
        "div",
        { class: "picker-grid" },
        containerBoxes,
        chipPicker("品质", "rarity", f.rarities, rerender((v) => (f.rarities = v))),
        chipPicker("物品类型", "item_type", f.item_types, rerender((v) => (f.item_types = v))),
        chipPicker("装备部位", "equip_slot", f.equip_slots, rerender((v) => (f.equip_slots = v))),
        chipPicker("职业", "hero_class", f.classes, rerender((v) => (f.classes = v))),
      ),
      el(
        "div",
        { class: "form-row" },
        field("最低等级", el("input", { type: "number", step: 1, value: f.level.min ?? "", placeholder: "不限", on: { input: (e) => (f.level.min = e.target.value) } })),
        field("最高等级", el("input", { type: "number", step: 1, value: f.level.max ?? "", placeholder: "不限", on: { input: (e) => (f.level.max = e.target.value) } })),
        triField("已锁定", f.locked, (v) => (f.locked = v)),
        triField("远古", f.ancient, (v) => (f.ancient = v)),
        field(
          "装备归属",
          select(
            EQUIP_OWNERS,
            f.equip_owner ?? "",
            (v) => {
              f.equip_owner = v || null;
            },
          ),
          "按部位是否为 Minion 区分角色装备与仆从装备",
        ),
      ),
      el("h3", { text: `词条条件（${draft.stats.length}/${MAX_STATS}）` }),
      draft.stats.length ? stats : el("p", { class: "muted", text: "没有条件时，只按筛选判断。" }),
      addStat,
      stepper(),
      editorErrors ? errorList(editorErrors) : null,
      el(
        "div",
        { class: "form-actions" },
        saveButton,
        previewButton,
        button("取消", closeEditor, { kind: "ghost" }),
      ),
    );
    replace(editorHost, form, renderPreview());
  }

  async function save(node) {
    const rule = ruleFromDraft(draft);
    editorErrors = null;
    const result = await mutate(node, "/rules/save", { rule }, (info) => {
      editorErrors = info;
      renderEditor();
      editorHost.querySelector(".error-box")?.scrollIntoView({ block: "nearest" });
    });
    if (result) {
      toast(`已保存规则“${result.rule.name}”。`, "ok");
      isNew = false;
      draft = draftFromRule(result.rule);
      renderList();
      renderEditor();
    }
  }

  async function preview(node) {
    editorErrors = null;
    await ctx.run(node, async () => {
      try {
        previewResult = await api.post("/rules/preview", { rule: ruleFromDraft(draft) });
      } catch (err) {
        previewResult = null;
        if (err instanceof ApiError && !err.info.sessionExpired) {
          editorErrors = err.info;
        } else {
          throw err;
        }
      }
      renderEditor();
      editorHost.querySelector(".error-box, .card:last-child")?.scrollIntoView({ block: "nearest" });
    });
  }

  // ---- 导入导出 ----

  async function exportRules(event) {
    await ctx.run(event.currentTarget, async () => {
      const blob = await api.download("/rules/export");
      const url = URL.createObjectURL(blob);
      const link = el("a", { href: url, download: "rules.json" });
      document.body.append(link);
      link.click();
      link.remove();
      setTimeout(() => URL.revokeObjectURL(url), 10000);
      toast("已导出 rules.json。", "ok");
    });
  }

  async function importRules(node) {
    const file = importFile.files?.[0];
    if (!file) {
      toast("请先选择要导入的规则文件。", "error");
      return;
    }
    let document;
    try {
      document = JSON.parse(await file.text());
    } catch (err) {
      toast("文件不是有效的 JSON。", "error");
      return;
    }
    const mode = importMode.value;
    if (mode === "replace") {
      const ok = await confirmDialog({
        title: "替换全部规则",
        body: ["导入的文件将替换现有的全部规则和词条容量。替换前的文件会自动备份。"],
        confirmText: "替换",
        danger: true,
      });
      if (!ok) return;
    }
    pageErrors = null;
    const result = await mutate(node, "/rules/import", { document, mode }, (info) => {
      pageErrors = info;
      renderMessages();
    });
    if (result) {
      renderMessages();
      const renamed = result.renamed.map((r) => `${r.from} → ${r.to}`).join("、");
      toast(`已导入 ${result.imported} 条规则${renamed ? `；改名：${renamed}` : ""}。`, "ok");
      importFile.value = "";
    }
  }

  function renderMessages() {
    replace(messages, pageErrors ? errorList(pageErrors) : null);
  }

  // ---- 锁定计划（M7） ----

  function renderPlan() {
    const snapshot = store.snapshot;
    if (!ctx.connected() || !snapshot?.preview) {
      replace(
        planHost,
        el("h2", { text: "立即按规则锁定" }),
        el("p", { class: "muted small", text: "连接游戏后，可直接把背包里命中规则的装备一键加锁。" }),
      );
      return;
    }
    const plan = lockPlan(snapshot.preview.slots);
    const allowed = store.state?.write_allowed === true;
    const onlineReadOnly = !allowed && store.state?.writes?.online === true;
    const busy = store.state?.operation?.status === "running";
    const reasons = store.state?.write_blockers ?? [];
    const names = plan.slice(0, 5).map((s) => `${CONTAINER_TEXT[s.container]}第 ${s.index + 1} 格 ${slotName(s)}`);
    replace(
      planHost,
      el("h2", { text: "立即按规则锁定" }),
      el("p", {
        text: plan.length
          ? `当前有 ${plan.length} 件装备符合保留规则且尚未锁定${plan.length > 50 ? "（每次最多锁定 50 件）" : ""}。`
          : "太好了，所有符合规则的装备都已经锁好了！",
      }),
      names.length ? el("ul", { class: "plan-list" }, ...names.map((text) => el("li", { text }))) : null,
      plan.length > names.length ? el("p", { class: "muted small", text: `还有 ${plan.length - names.length} 件…` }) : null,
      el(
        "div",
        { class: "button-row" },
        button(
          plan.length ? `一键锁定这 ${Math.min(plan.length, 50)} 件装备` : "无需锁定",
          (e) =>
            ctx.run(e.currentTarget, async () => {
              try {
                await previewThenApply(ctx, {
                  path: "/rules/apply",
                  body: { expected_snapshot: snapshot.snapshot.captured_at },
                  title: "按规则批量锁定装备",
                });
              } catch (err) {
                if (err instanceof ApiError && err.info.code === "stale_snapshot") {
                  toast("背包刚刚发生变化，已刷新，请再点一次。", "info");
                  await ctx.loadSnapshot();
                  return;
                }
                throw err;
              }
            }),
          { iconName: "lock", kind: "primary", disabled: !allowed || busy || plan.length === 0 },
        ),
        onlineReadOnly
          ? button("一键开启在线操作", (e) => ctx.run(e.currentTarget, () => enableOnlineWrites(ctx)), { kind: "primary" })
          : null,
      ),
      !allowed && !onlineReadOnly ? el("p", { class: "muted small", text: reasons.join("；") }) : null,
    );
  }

  ctx.onChange((change) => {
    if (change === "rules") {
      renderTemplates();
      renderList();
      renderCapacity();
      renderPlan();
    } else if (change === "catalog") {
      renderTemplates();
      renderList();
      renderCapacity();
      renderEditor();
    } else if (change === "snapshot") {
      updateObserved();
      renderPlan();
    } else if (change === "state" || change === "operation") {
      renderPlan();
    }
  });
  renderTemplates();
  renderList();
  renderCapacity();
  renderEditor();
  renderPlan();
  return { show() {} };
}
