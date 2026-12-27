// 词条组合页：按装备分组管理命名组合、主/副/随机词条池、导入导出、复制、批量删除与只读预演。

import { button, confirmDialog, el, field, replace, select, toast } from "./dom.js";
import { actionText, errorSummary } from "./logic.js";
import { previewThenApply } from "./writes.js";
import {
  COMBO_ACTION_TEXT,
  MAX_LOCK_BATCH,
  assetsForEquipSlot,
  buildTargetsFromText,
  comboSummaryText,
  draftFromCombo,
  draftToDraftPayload,
  draftToSavePayload,
  emptyComboDraft,
  emptyCondition,
  equipSlotOptions,
  groupKeyOf,
  lockTargetsFromPreview,
  statLabelLookup,
} from "./combos-logic.js";

export function createCombos(ctx, root) {
  const { store, api } = ctx;
  let data = null; // GET /affix-combos 返回
  let filterSlot = "";
  let editor = null; // { group, combo } 草稿（直接编辑其字段，局部重绘池区域）
  const checkedIds = new Set();
  const previewCheckedIds = new Set();
  let previewData = null;
  let busy = false;

  const messages = el("div", { class: "messages", attrs: { "aria-live": "polite" } });
  const editorHost = el("div", { class: "editor-host" });
  const listHost = el("div", { class: "combo-list-host" });
  const previewHost = el("div", { class: "combo-preview-host" });

  const importFile = el("input", { type: "file", accept: ".json,application/json" });
  const importMode = select(
    [
      { value: "append", label: "追加（合并同分组，冲突 id 自动改名）" },
      { value: "replace", label: "替换全部" },
    ],
    "append",
  );
  const slotFilter = select(
    [{ value: "", label: "全部装备部位" }],
    "",
    (value) => {
      filterSlot = value;
      renderList();
    },
  );

  const previewAllBtn = button("预演全部启用组合", runPreviewAll, { iconName: "search" });
  const deleteSelectedBtn = button("批量删除所选", deleteSelected, { kind: "danger-ghost" });

  replace(
    root,
    el(
      "div",
      { class: "toolbar" },
      button("新建词条组合", openNewEditor, { iconName: "plus", kind: "primary" }),
      previewAllBtn,
      button("刷新", loadAll, { iconName: "refresh" }),
      button("导出 JSON", exportDoc, { iconName: "download" }),
      field("导入文件", importFile),
      field("导入方式", importMode),
      button("导入", importDoc, { iconName: "upload" }),
    ),
    el(
      "div",
      { class: "card" },
      el("p", { class: "small" }, "按装备部位（或具体装备资源名）分组管理多个命名组合。每个组合分别设置主词条（全部命中）、副词条（按门槛命中）与随机词条池（默认不约束）。预演为纯只读；命中项锁定走既有“预演 → 确认 → 备份 → 应用”流程。"),
      el("div", { class: "toolbar" }, field("按部位筛选分组", slotFilter), deleteSelectedBtn),
    ),
    messages,
    editorHost,
    previewHost,
    listHost,
  );

  function enumEntries(kind) {
    return store.catalog?.enums?.[kind] ?? [];
  }

  function revision() {
    return data?.revision ?? "";
  }

  function statusById(id) {
    return (data?.status ?? []).find((s) => s.id === id) ?? null;
  }

  function equipLabel(slotName) {
    const entries = enumEntries("EquipSlot");
    const found = entries.find((e) => e.name === slotName);
    return found ? `${found.label || found.name}（${slotName}）` : slotName;
  }

  function showError(err) {
    messages.append(
      el("p", { class: "banner banner-error", text: err instanceof api.ApiError ? errorSummary(err.info) : String(err?.message ?? err) }),
    );
    setTimeout(() => messages.querySelector(".banner-error")?.remove(), 12000);
  }

  function refreshToolbarState() {
    previewAllBtn.disabled = busy || !ctx.connected();
    previewAllBtn.title = ctx.connected() ? "对当前快照预演全部启用组合" : "连接游戏后可预演词条组合";
    const n = checkedIds.size;
    replace(deleteSelectedBtn, el("span", { text: n ? `批量删除所选（${n}）` : "批量删除所选" }));
  }

  async function loadAll() {
    try {
      data = await api.get("/affix-combos");
    } catch (err) {
      showError(err);
    }
    // 清理已不存在的勾选 id
    const alive = new Set((data?.document?.groups ?? []).flatMap((g) => g.combos.map((c) => c.id)));
    for (const id of [...checkedIds]) {
      if (!alive.has(id)) checkedIds.delete(id);
    }
    renderFilterOptions();
    refreshToolbarState();
    renderList();
  }

  function renderFilterOptions() {
    const opts = [{ value: "", label: "全部装备部位" }, ...equipSlotOptions(store.catalog)];
    const current = filterSlot;
    replace(slotFilter, ...opts.map((o) => {
      const opt = el("option", { value: o.value, text: o.label });
      if (o.value === current) opt.selected = true;
      return opt;
    }));
  }

  function equipSlotSelect(current, onChange) {
    const opts = equipSlotOptions(store.catalog);
    if (!opts.length) {
      // 未连接时无枚举目录：提供文本输入回退。
      return el("input", {
        type: "text",
        value: current,
        attrs: { placeholder: "填写装备部位枚举常量名，连接后可下拉选择" },
        on: { input: (e) => onChange(e.target.value) },
      });
    }
    return select(opts, current, onChange);
  }

  function openNewEditor() {
    const opts = equipSlotOptions(store.catalog);
    const defaultSlot = opts.find((o) => !o.value.toLowerCase().includes("none"))?.value ?? opts[0]?.value ?? "";
    editor = {
      group: { equip_slot: defaultSlot, asset: null },
      combo: emptyComboDraft(),
    };
    renderEditor();
    editorHost.scrollIntoView({ block: "nearest" });
  }

  function openEdit(group, combo) {
    editor = draftFromCombo(group, combo);
    renderEditor();
    editorHost.scrollIntoView({ block: "nearest" });
  }

  function renderEditor() {
    replace(editorHost);
    if (!editor) return;
    const poolHosts = {};

    const card = el(
      "section",
      { class: "card editor-card" },
      el("h2", { text: editor.combo.id ? `编辑词条组合（${editor.combo.id}）` : "新建词条组合" }),
    );

    const slotSelect = field(
      "装备部位",
      equipSlotSelect(editor.group.equip_slot, (value) => {
        editor.group.equip_slot = value;
        refreshAssetHint();
      }),
      "组合只匹配该部位的装备；复制也限制在同部位分组之间。",
    );
    card.append(slotSelect);

    const assetInput = el("input", {
      type: "text",
      value: editor.group.asset ?? "",
      attrs: { list: "combo-asset-datalist", placeholder: "留空表示该部位通用分组" },
      on: {
        input: (e) => {
          editor.group.asset = e.target.value.trim() ? e.target.value.trim() : null;
          refreshAssetHint();
        },
      },
    });
    const datalist = el("datalist", { id: "combo-asset-datalist" });
    const assetHint = el("p", { class: "hint small" });
    card.append(field("具体装备资源名（可选）", assetInput), datalist, assetHint);

    function refreshAssetHint() {
      const assets = assetsForEquipSlot(store.snapshot, editor.group.equip_slot, store.catalog);
      replace(datalist, ...assets.map((a) => el("option", { value: a })));
      assetHint.textContent = editor.group.asset
        ? `仅匹配资源名为 ${editor.group.asset} 的装备（快照中该部位候选 ${assets.length} 种）。`
        : `当前为部位通用分组：匹配所有 ${editor.group.equip_slot || "指定部位"} 装备（快照中该部位候选资源 ${assets.length} 种）。`;
    }
    refreshAssetHint();

    const nameInput = el("input", {
      type: "text",
      value: editor.combo.name,
      attrs: { maxlength: 64 },
      on: { input: (e) => (editor.combo.name = e.target.value) },
    });
    const actionSelect = select(
      [
        { value: "lock", label: "锁定（lock）——预演命中项可进入锁定" },
        { value: "mark", label: "仅标记（mark）——只在预演中标出，不执行锁定" },
      ],
      editor.combo.action,
      (value) => (editor.combo.action = value),
    );
    card.append(field("组合名称", nameInput), field("命中动作", actionSelect));

    // 品质多选
    const rarityBox = el("div", { class: "checkbox-list" });
    const rarityEntries = enumEntries("Rarity");
    if (rarityEntries.length) {
      for (const r of rarityEntries) {
        const cb = el("input", {
          type: "checkbox",
          checked: editor.combo.rarities.includes(r.name),
          on: {
            change: (e) => {
              if (e.target.checked) {
                if (!editor.combo.rarities.includes(r.name)) editor.combo.rarities.push(r.name);
              } else {
                editor.combo.rarities = editor.combo.rarities.filter((x) => x !== r.name);
              }
            },
          },
        });
        rarityBox.append(el("label", { class: "checkbox-inline" }, cb, el("span", { text: r.label || r.name })));
      }
    } else {
      rarityBox.append(el("span", { class: "muted small", text: "未连接时默认不限品质" }));
    }
    card.append(field("限定品质（不勾选为不限）", rarityBox));

    const statDatalist = el("datalist", { id: "combo-stat-datalist" });
    for (const s of enumEntries("Stat")) {
      statDatalist.append(el("option", { value: s.name, label: s.label || s.name }));
    }
    card.append(statDatalist);

    function renderPoolBlock(key, title, minKey, minLabel, hintText) {
      const host = el("div", { class: "card inner-card" });
      poolHosts[key] = host;
      const draw = () => {
        const list = editor.combo[key];
        const children = [
          el("div", { class: "toolbar" }, el("h3", { text: `${title}（${list.length} 条）` }), button("添加条件", () => {
            list.push(emptyCondition());
            draw();
          })),
        ];
        list.forEach((cond, idx) => {
          const statInput = el("input", {
            type: "text",
            value: cond.stat ?? "",
            attrs: { list: "combo-stat-datalist", placeholder: "属性枚举名，如 StatWeaponDamage" },
            on: { input: (e) => (cond.stat = e.target.value) },
          });
          const kindSelect = select(
            [
              { value: "", label: "不限数值类型" },
              ...enumEntries("ModifierKind").map((k) => ({ value: k.name, label: k.label || k.name })),
            ],
            cond.kind ?? "",
            (v) => (cond.kind = v || null),
          );
          const opSelect = select(
            [
              { value: "gte", label: "≥" },
              { value: "lte", label: "≤" },
              { value: "between", label: "区间" },
            ],
            cond.op,
            (v) => {
              cond.op = v;
              if (v === "between" && cond.value2 === undefined) cond.value2 = cond.value ?? 0;
              draw();
            },
          );
          const valueInput = el("input", {
            type: "number",
            value: cond.value ?? 0,
            attrs: { step: "any" },
            on: { input: (e) => (cond.value = e.target.value) },
          });
          const controls = [
            field("属性", statInput),
            field("类型", kindSelect),
            field("运算", opSelect),
            field("数值", valueInput),
          ];
          if (cond.op === "between") {
            controls.push(
              field("上限", el("input", {
                type: "number",
                value: cond.value2 ?? 0,
                attrs: { step: "any" },
                on: { input: (e) => (cond.value2 = e.target.value) },
              })),
            );
          }
          controls.push(button("移除", () => {
            list.splice(idx, 1);
            draw();
          }, { kind: "danger-ghost" }));
          children.push(el("div", { class: "toolbar cond-row" }, ...controls));
        });
        if (minKey) {
          const minInput = el("input", {
            type: "number",
            value: editor.combo[minKey],
            attrs: { min: 0, max: list.length, step: 1 },
            on: {
              input: (e) => {
                editor.combo[minKey] = e.target.value === "" ? "" : Number(e.target.value);
              },
            },
          });
          children.push(field(minLabel, minInput, `${hintText} 当前池共 ${list.length} 条条件。`));
        }
        replace(host, ...children);
      };
      draw();
      return host;
    }

    card.append(
      el("p", { class: "small muted", text: "判定说明：主词条池要求全部命中；副词条按“至少命中数”命中；随机词条池命中数为 0 时不约束。三池按“与”关系合并（任一不满足即不命中；存在数值缺失且可能命中时返回未知）。" }),
      renderPoolBlock("main", "主词条池", null, "", ""),
      renderPoolBlock("sub", "副词条池", "sub_min_hits", "副词条至少命中条数", "默认等于副词条条数（全部要命中）；改小即可表达“N 选 M”。"),
      renderPoolBlock("pool", "随机词条池", "pool_min_hits", "随机池至少命中条数", "设为 0 表示不约束随机词条池；设为正整数则要求随机词条中至少命中对应条数。"),
      el(
        "div",
        { class: "toolbar" },
        button("保存组合", (e) => ctx.run(e.currentTarget, saveEditor), { kind: "primary", iconName: "check" }),
        button("预演草稿（不保存）", (e) => ctx.run(e.currentTarget, previewDraft), { disabled: !ctx.connected(), title: ctx.connected() ? "评估当前编辑器内容" : "连接游戏后可预演" }),
        button("关闭编辑器", () => {
          editor = null;
          replace(editorHost);
        }),
      ),
    );
    replace(editorHost, card);
  }

  async function saveEditor() {
    const payload = draftToSavePayload(editor, { includeId: true });
    if (!payload.ok) {
      toast(payload.error, "error");
      return;
    }
    const res = await api.post("/affix-combos/save", {
      group: payload.group,
      combo: payload.combo,
      expected_revision: revision(),
    });
    editor = null;
    replace(editorHost);
    await loadAll();
    toast(res.created ? "已新建词条组合。" : "已保存词条组合修改。", "ok");
  }

  async function previewDraft() {
    const payload = draftToDraftPayload(editor);
    if (!payload.ok) {
      toast(payload.error, "error");
      return;
    }
    const res = await api.post("/affix-combos/preview", { draft: { group: payload.group, combo: payload.combo } });
    acceptPreview(res);
  }

  async function runPreviewAll() {
    const res = await api.post("/affix-combos/preview", {});
    acceptPreview(res);
  }

  async function runPreviewIds(ids) {
    if (!ctx.connected()) {
      toast("请先连接游戏再预演词条组合。", "error");
      return;
    }
    const res = await api.post("/affix-combos/preview", ids?.length ? { ids } : {});
    acceptPreview(res);
  }

  function acceptPreview(res) {
    previewData = res;
    previewCheckedIds.clear();
    for (const c of res.combos ?? []) {
      if (c.valid !== false) previewCheckedIds.add(c.id);
    }
    renderList();
    renderPreview();
    if (res.combos?.length) {
      previewHost.scrollIntoView({ block: "nearest" });
    }
  }

  async function deleteIds(ids) {
    const ok = await confirmDialog({
      title: "删除词条组合",
      body: [`将删除 ${ids.length} 个命名组合。文件删除前会自动备份到数据目录 backups/affix_combos。`],
      confirmText: "删除",
      danger: true,
    });
    if (!ok) return;
    await api.post("/affix-combos/delete", { ids, expected_revision: revision() });
    for (const id of ids) checkedIds.delete(id);
    await loadAll();
    toast(`已删除 ${ids.length} 个词条组合。`, "ok");
  }

  async function deleteSelected() {
    if (!checkedIds.size) {
      toast("请先勾选要批量删除的组合。", "error");
      return;
    }
    await deleteIds([...checkedIds]);
  }

  async function deleteGroup(group) {
    const ok = await confirmDialog({
      title: "删除整个装备分组",
      body: [`将删除 ${equipLabel(group.equip_slot)}（${group.asset ?? "部位通用"}）分组及其全部 ${group.combos.length} 个组合。`],
      confirmText: "删除分组",
      danger: true,
    });
    if (!ok) return;
    await api.post("/affix-combos/delete", {
      groups: [{ equip_slot: group.equip_slot, asset: group.asset ?? null }],
      expected_revision: revision(),
    });
    await loadAll();
    toast("已删除分组。", "ok");
  }

  async function toggleEnabled(group, combo, enabled) {
    await api.post("/affix-combos/save", {
      group: { equip_slot: group.equip_slot, asset: group.asset ?? null },
      combo: { ...combo, enabled },
      expected_revision: revision(),
    });
    await loadAll();
  }

  async function copyDialog(groupsAndCombos) {
    // groupsAndCombos: { keys: [{equip_slot, asset}], ids?: [...], label, equipSlot }
    const equipSlot = groupsAndCombos.equipSlot;
    const modeSelect = select(
      [
        { value: "append", label: "追加（保留目标原有组合，副本分配新 id）" },
        { value: "replace", label: "替换（清空目标分组原有组合后写入副本）" },
      ],
      "append",
    );
    const autoRadio = el("input", { type: "radio", name: "combo-copy-target-mode", checked: true });
    const manualRadio = el("input", { type: "radio", name: "combo-copy-target-mode" });
    const linesInput = el("textarea", {
      rows: 4,
      attrs: { placeholder: "每行一个同部位目标装备资源名；特殊记号 * 表示“部位通用分组”" },
      disabled: true,
    });
    autoRadio.addEventListener("change", () => (linesInput.disabled = autoRadio.checked));
    manualRadio.addEventListener("change", () => (linesInput.disabled = autoRadio.checked));

    const ok = await confirmDialog({
      title: `复制词条组合（${groupsAndCombos.label}）`,
      body: [
        el("p", { class: "small", text: `源部位：${equipLabel(equipSlot)}。出于同部位语义约束，只会复制到同部位的目标分组。` }),
        el("label", { class: "checkbox-inline" }, autoRadio, el("span", { text: "自动复制到当前快照中同部位的其它装备资源分组（需已连接）" })),
        el("label", { class: "checkbox-inline" }, manualRadio, el("span", { text: "指定目标装备资源分组：" })),
        linesInput,
        field("复制方式", modeSelect),
      ],
      confirmText: "执行复制",
    });
    if (!ok) return;

    const useAuto = autoRadio.checked;
    if (useAuto && !ctx.connected()) {
      toast("未连接游戏时没有快照，请改用“指定目标装备资源分组”。", "error");
      return;
    }
    let targets = [];
    if (!useAuto) {
      const parsed = buildTargetsFromText(equipSlot, linesInput.value);
      if (!parsed.ok) {
        toast(parsed.error, "error");
        return;
      }
      targets = parsed.targets;
    }
    const res = await api.post("/affix-combos/copy", {
      ...(groupsAndCombos.ids ? { source_ids: groupsAndCombos.ids } : { source_group: groupsAndCombos.group }),
      targets,
      mode: modeSelect.value,
      expected_revision: revision(),
    });
    await loadAll();
    toast(`复制完成：生成 ${res.copied} 个组合副本，新建 ${res.created_groups} 个目标分组。`, "ok");
  }

  async function exportDoc() {
    const blob = await api.download("/affix-combos/export");
    const url = URL.createObjectURL(blob);
    const link = el("a", { href: url, download: "affix-combos.json" });
    document.body.append(link);
    link.click();
    link.remove();
    setTimeout(() => URL.revokeObjectURL(url), 10000);
    toast("已导出 affix-combos.json。", "ok");
  }

  async function importDoc(event) {
    const file = importFile.files?.[0];
    if (!file) {
      toast("请先选择要导入的词条组合 JSON 文件。", "error");
      return;
    }
    let documentJson;
    try {
      documentJson = JSON.parse(await file.text());
    } catch {
      toast("文件不是有效的 JSON。", "error");
      return;
    }
    if (importMode.value === "replace") {
      const ok = await confirmDialog({
        title: "替换全部词条组合",
        body: ["导入方式选择了“替换全部”，现有词条组合将被文件内容整体替换（替换前自动备份旧文件）。确认继续？"],
        confirmText: "替换导入",
        danger: true,
      });
      if (!ok) return;
    }
    await ctx.run(event.currentTarget, async () => {
      const res = await api.post("/affix-combos/import", {
        document: documentJson,
        mode: importMode.value,
        expected_revision: revision(),
      });
      importFile.value = "";
      await loadAll();
      const renameNote = res.renamed?.length ? `，其中 ${res.renamed.length} 个 id 冲突已自动改名` : "";
      toast(`成功导入 ${res.imported} 个词条组合${renameNote}。`, "ok");
    });
  }

  function renderList() {
    refreshToolbarState();
    const groups = data?.document?.groups ?? [];
    const visible = groups.filter((g) => !filterSlot || g.equip_slot === filterSlot);
    const children = [];
    if (!data) {
      children.push(el("p", { class: "muted", text: "正在加载词条组合…" }));
    } else if (!visible.length) {
      children.push(el("p", { class: "muted", text: groups.length ? "没有符合筛选部位的分组。" : "还没有词条组合分组，点击上方“新建词条组合”开始配置。" }));
    }
    const statLabel = statLabelLookup(store.catalog);

    for (const group of visible) {
      const keyStr = groupKeyOf(group);
      const rows = group.combos.map((combo) => {
        const st = statusById(combo.id);
        const cb = el("input", {
          type: "checkbox",
          checked: checkedIds.has(combo.id),
          on: {
            change: (e) => {
              if (e.target.checked) checkedIds.add(combo.id);
              else checkedIds.delete(combo.id);
              refreshToolbarState();
            },
          },
        });
        const enabledCb = el("input", {
          type: "checkbox",
          checked: combo.enabled !== false,
          on: {
            change: (e) => {
              ctx.run(e.currentTarget, () => toggleEnabled(group, combo, e.target.checked));
            },
          },
        });
        const lastPreview = previewData?.combos?.find((c) => c.id === combo.id);
        const summary = comboSummaryText(combo, statLabel);
        return el(
          "div",
          { class: "row combo-row card inner-card" },
          el("div", { class: "toolbar" },
            cb,
            el("label", { class: "checkbox-inline", title: "是否启用" }, enabledCb, el("span", { class: "small", text: "启用" })),
            el("strong", { text: combo.name }),
            el("span", { class: "badge", text: actionText(combo.action) }),
            st?.valid === false ? el("span", { class: "badge badge-warn", text: "常量名无法解析" }) : null,
            lastPreview ? el("span", { class: "small muted", text: `上次预演：命中 ${lastPreview.matched_count}，未知 ${lastPreview.unknown_count}` }) : null,
          ),
          el("p", { class: "small", text: summary, title: (st?.errors ?? []).map((e) => e.message).join("；") }),
          el("div", { class: "toolbar" },
            button("编辑", () => openEdit(group, combo)),
            button("预演", () => runPreviewIds([combo.id]), { disabled: !ctx.connected() }),
            button("复制", (e) => ctx.run(e.currentTarget, () => copyDialog({
              ids: [combo.id],
              label: combo.name,
              equipSlot: group.equip_slot,
            }))),
            button("删除", () => deleteIds([combo.id]).catch(showError), { kind: "danger-ghost" }),
          ),
        );
      });

      children.push(
        el(
          "section",
          { class: "card", data: { groupKey: keyStr } },
          el("div", { class: "toolbar" },
            el("h3", { text: `${equipLabel(group.equip_slot)} · ${group.asset ?? "部位通用分组"}` }),
            el("span", { class: "muted small", text: `${group.combos.length} 个组合` }),
            button("整组复制", (e) => ctx.run(e.currentTarget, () => copyDialog({
              group: { equip_slot: group.equip_slot, asset: group.asset ?? null },
              label: `${group.equip_slot} / ${group.asset ?? "部位通用"} 整组`,
              equipSlot: group.equip_slot,
            }))),
            button("删除整组", () => deleteGroup(group).catch(showError), { kind: "danger-ghost" }),
          ),
          ...rows,
        ),
      );
    }
    replace(listHost, ...children);
  }

  async function lockFromPreview() {
    if (!previewData) return;
    const { items, totalFound, truncated } = lockTargetsFromPreview(previewData.combos, [...previewCheckedIds]);
    if (!items.length) {
      toast("所选组合中没有“判定为命中且尚未锁定”的可写项（仅标记组合不进入锁定）。", "info");
      return;
    }
    if (truncated > 0) {
      toast(`命中 ${totalFound} 项超出单批 ${MAX_LOCK_BATCH} 上限，本次仅处理前 ${MAX_LOCK_BATCH} 项（忽略 ${truncated} 项）。`, "info");
    }
    await previewThenApply(ctx, {
      path: "/inventory/lock",
      body: { items },
      title: "词条组合命中锁定",
    });
  }

  function renderPreview() {
    if (!previewData) {
      replace(previewHost);
      return;
    }
    const blocks = previewData.combos.map((combo) => {
      const cb = el("input", {
        type: "checkbox",
        checked: previewCheckedIds.has(combo.id),
        on: {
          change: (e) => {
            if (e.target.checked) previewCheckedIds.add(combo.id);
            else previewCheckedIds.delete(combo.id);
          },
        },
      });
      const header = el(
        "div",
        { class: "toolbar" },
        el("label", { class: "checkbox-inline" }, cb, el("strong", { text: `用于锁定：${combo.name}` })),
        el("span", { class: "small muted", text: `命中 ${combo.matched_count} · 未知 ${combo.unknown_count}${combo.truncated ? "（列表已截断至前 500 条）" : ""}` }),
        el("span", { class: "badge", text: COMBO_ACTION_TEXT[combo.action] ?? combo.action }),
      );
      const rows = (combo.items ?? []).map((item) =>
        el(
          "tr",
          {},
          el("td", { text: `${item.container === "inventory" ? "背包" : "仓库"} #${item.index}` }),
          el("td", { text: item.name ?? "" }),
          el("td", { text: item.rarity?.label || item.rarity?.name || "" }),
          el("td", { text: item.locked ? "已锁定" : "未锁定" }),
          el("td", { text: item.verdict === "match" ? "命中" : `未知：${(item.reasons ?? []).join("；")}` }),
        ),
      );
      return el(
        "div",
        { class: "card inner-card" },
        header,
        combo.valid === false ? el("p", { class: "banner banner-warn", text: `组合常量名无法解析：${(combo.errors ?? []).map((e) => e.message).join("；")}` }) : null,
        rows.length
          ? el("table", { class: "table" },
              el("thead", {}, el("tr", {}, el("th", { text: "位置" }), el("th", { text: "名称" }), el("th", { text: "品质" }), el("th", { text: "锁定状态" }), el("th", { text: "判定" }))),
              el("tbody", {}, ...rows),
            )
          : el("p", { class: "muted small", text: "当前快照中该组合没有命中或未知的装备实例。" }),
      );
    });

    replace(
      previewHost,
      el(
        "section",
        { class: "card" },
        el("div", { class: "toolbar" },
          el("h2", { text: `词条组合预演结果（快照 ${previewData.captured_at}）` }),
          button("对勾选组合的锁定命中项预演并锁定", (e) => ctx.run(e.currentTarget, lockFromPreview), {
            kind: "primary",
            disabled: !previewData.combos.length,
          }),
          button("清除预演结果", () => {
            previewData = null;
            replace(previewHost);
            renderList();
          }),
        ),
        ...blocks,
      ),
    );
  }

  ctx.onChange((change) => {
    if (change === "catalog") {
      renderFilterOptions();
      refreshToolbarState();
      renderList();
    } else if (change === "state") {
      refreshToolbarState();
    }
  });

  loadAll();

  return {
    show() {
      refreshToolbarState();
    },
    hide() {},
  };
}
