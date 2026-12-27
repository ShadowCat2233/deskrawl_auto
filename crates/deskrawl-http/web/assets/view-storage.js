// 仓库页（M11b-3）：页卡片、分区下拉、格子选择、预演对比、确认执行与搬运回执。

import { confirmDialog, el, replace, toast } from "./dom.js";
import {
  STORAGE_ZONE_CATEGORIES,
  formatTime,
  pauseReasonText,
  receiptTitle,
  transferDirectionText,
  transferOutcomeText,
  transferPlanSummary,
  transferSourceKind,
  zoneSelectOptions,
  warehouseContainerSlots,
} from "./logic.js";
import { receiptView } from "./writes.js";

export function createStorage(ctx, root) {
  const { store, api } = ctx;
  const selected = new Set();
  let direction = "deposit";
  let includeLocked = true;
  let draftZones = null;
  let zonesDirty = false;
  let previewData = null;
  let previewSignature = null;
  let lastReceipt = null;
  let receipts = [];
  let busy = false;

  const toolbar = el("div", { class: "toolbar" });
  const statusHost = el("div", { class: "messages", attrs: { "aria-live": "polite" } });
  const pagesHost = el("div", { class: "storage-pages" });
  const zonesHost = el("section", { class: "card storage-zones" });
  const transferHost = el("section", { class: "card storage-transfer" });
  const previewHost = el("div", { class: "storage-preview" });
  const receiptsHost = el("section", { class: "card storage-receipts" });

  replace(root, toolbar, statusHost, pagesHost, zonesHost, transferHost, previewHost, receiptsHost);

  function selectionSignature() {
    return `${direction}|${includeLocked ? 1 : 0}|${[...selected].join(",")}`;
  }

  function resetPreview() {
    previewData = null;
    previewSignature = null;
  }

  function syncZonesFromStore() {
    draftZones = { ...(store.storage?.zones ?? {}) };
    zonesDirty = false;
  }

  async function loadReceipts() {
    try {
      const data = await api.get("/storage/receipts?limit=20");
      receipts = data?.receipts ?? [];
      renderReceipts();
    } catch (err) {
      ctx.reportError(err, "读取搬运回执失败：");
    }
  }

  async function refreshAll() {
    await Promise.all([ctx.loadStorage(), ctx.loadSnapshot(), ctx.loadSettings()]);
    await loadReceipts();
  }

  function renderToolbar() {
    const confirmed = Boolean(store.storage?.drag_confirmed);
    replace(
      toolbar,
      ctxButton("刷新仓库", refreshAll),
      confirmed
        ? ctxButton("撤销拖拽确认", async () => {
            await api.post("/managed/drag-confirm", { confirmed: false });
            await ctx.loadStorage();
            toast("已撤销“没有在拖拽物品”确认，搬运接口将拒绝执行。", "info");
          })
        : ctxButton("确认未在拖拽物品", async () => {
            await api.post("/managed/drag-confirm", { confirmed: true });
            await ctx.loadStorage();
            toast("已确认本次会话未在拖拽物品。", "ok");
          }),
      el("span", { class: "muted small", text: "预演只读；执行前会完整备份存档目录，首次只允许一个搬运步骤。" }),
    );
  }

  function ctxButton(label, action, opts = {}) {
    const btn = el("button", {
      type: "button",
      class: opts.primary ? "btn btn-primary" : "btn",
      text: label,
      on: {
        click: (event) =>
          ctx.run(event.currentTarget, async () => {
            try {
              await action();
            } catch (err) {
              ctx.reportError(err);
            }
          }),
      },
    });
    return btn;
  }

  function renderStatus() {
    if (!ctx.connected()) {
      replace(statusHost, el("p", { class: "banner", text: "尚未连接游戏。连接游戏并进入角色后显示仓库页与分区。" }));
      return;
    }
    const data = store.storage;
    if (!data) {
      const info = store.storageError;
      replace(
        statusHost,
        el("p", { class: "banner banner-warn", text: info ? `读取仓库信息失败：${info.message}` : "正在读取仓库页布局……" }),
      );
      return;
    }
    const items = [];
    const issues = data.layout?.issues ?? [];
    if (issues.length) {
      items.push(el("p", { class: "banner banner-warn", text: `部分仓库信息读取失败：${issues.join("；")}` }));
    }
    if (data.online) {
      items.push(
        el("p", {
          class: data.allow_online ? "banner banner-warn" : "banner banner-error",
          text: data.allow_online
            ? "当前是在线角色：已允许写入，本地备份无法回滚服务器存档。"
            : "当前是在线角色：未允许在线写入，搬运将被拒绝（可在“设置 → 写操作”中开启）。",
        }),
      );
    }
    if (!data.drag_confirmed) {
      items.push(el("p", { class: "banner banner-warn", text: "本次会话尚未确认“没有在拖拽物品”（D-023）；执行搬运前请点击上方确认按钮。" }));
    }
    replace(statusHost, ...items);
  }

  function renderPages() {
    const data = store.storage;
    const pages = data?.layout?.pages ?? [];
    if (!pages.length) {
      replace(pagesHost);
      return;
    }
    const zones = draftZones ?? data.zones ?? {};
    const cards = pages.map((page) => {
      const assigned = STORAGE_ZONE_CATEGORIES.filter((c) => Number(zones[c.key]) === page.index).map((c) => c.label);
      return el(
        "div",
        { class: ["card", "storage-page-card", !page.unlocked && "is-locked"] },
        el("div", { class: "storage-page-head" }, el("strong", { text: `第 ${page.index + 1} 页` }), el("span", { class: page.unlocked ? "badge" : "badge badge-muted", text: page.unlocked ? "已解锁" : "未解锁" })),
        el("p", { class: "small", text: page.unlocked ? `占用 ${page.used} 格 · 空闲 ${page.free} 格` : `占用 ${page.used} 格（锁定页）` }),
        el("p", { class: "muted small", text: assigned.length ? `分区：${assigned.join("、")}` : "未分配类别" }),
      );
    });
    replace(pagesHost, ...cards);
  }

  function zoneOptionsSelect(key, pages, current) {
    const options = zoneSelectOptions(pages);
    const selectNode = el(
      "select",
      {
        class: "input",
        on: {
          change: (event) => {
            draftZones = { ...(draftZones ?? store.storage?.zones ?? {}), [key]: Number(event.target.value) };
            zonesDirty = true;
            renderPages();
          },
        },
      },
      ...options.map((opt) => el("option", { value: opt.value, text: opt.label, disabled: opt.disabled })),
    );
    selectNode.value = String(current ?? 0);
    return selectNode;
  }

  function renderZones() {
    const data = store.storage;
    const pages = data?.layout?.pages ?? [];
    if (!data || !pages.length) {
      replace(zonesHost);
      return;
    }
    if (!draftZones || !zonesDirty) {
      draftZones = { ...data.zones };
    }
    const rows = STORAGE_ZONE_CATEGORIES.map((cat) =>
      el(
        "label",
        { class: "form-row storage-zone-row" },
        el("span", { class: "storage-zone-label", text: cat.label }),
        zoneOptionsSelect(cat.key, pages, draftZones[cat.key] ?? 0),
      ),
    );
    replace(
      zonesHost,
      el("h2", { text: "仓库分区（类别 → 目标页）" }),
      el("p", { class: "muted small", text: "保存时校验页号存在；未解锁页在预演与执行前拒绝。修改分区后建议重新预演。" }),
      el("div", { class: "storage-zone-grid" }, ...rows),
      (() => {
        const st = store.settings?.settings?.storage ?? {};
        const autoCb = el("input", { type: "checkbox" });
        autoCb.checked = st.auto_organize === true;
        const interval = el("input", {
          type: "number",
          min: "2",
          max: "60",
          value: String(st.auto_organize_interval_secs ?? 2),
        });
        const threshold = el("input", {
          type: "number",
          min: "0",
          max: "80",
          value: String(st.equip_free_threshold ?? 0),
        });
        const scope = el(
          "select",
          {},
          ...[
            { value: "all", label: "全部装备" },
            { value: "locked", label: "仅锁定装备" },
            { value: "unlocked", label: "仅未锁定装备" },
          ].map((o) => el("option", { value: o.value, text: o.label })),
        );
        scope.value = st.equip_scope ?? "all";
        const saveAuto = ctxButton("保存自动整理设置", async () => {
          const settings = store.settings;
          if (!settings) return;
          await api.post("/settings", {
            settings: {
              ...settings.settings,
              storage: {
                ...settings.settings.storage,
                auto_organize: autoCb.checked,
                auto_organize_interval_secs: Number(interval.value) || 2,
                equip_free_threshold: Number(threshold.value) || 0,
                equip_scope: scope.value,
              },
            },
            expected_revision: settings.revision,
          });
          toast("自动整理设置已保存。", "ok");
          await ctx.loadSettings();
          await ctx.loadStorage();
        });
        return el(
          "div",
          { class: "auto-organize" },
          el("h3", { text: "后台自动整理（默认关闭）" }),
          el(
            "label",
            { class: "check" },
            autoCb,
            el("span", { text: "启用后台自动整理：定时把宝石/符文与（背包空格 ≤ 阈值时）装备存入各自分区页" }),
          ),
          el(
            "div",
            { class: "form-row" },
            field("检查间隔（秒，2–60）", interval),
            field("背包剩余空格阈值（0 关闭）", threshold),
            field("装备范围", scope),
            saveAuto,
          ),
        );
      })(),
      el(
        "div",
        { class: "form-actions" },
        ctxButton("按类型快捷分区", async () => {
          const unlocked = pages
            .filter((p) => p.unlocked)
            .map((p) => p.index)
            .sort((a, b) => a - b);
          const pick = (target) => {
            const le = unlocked.filter((i) => i <= target);
            return le.length ? le[le.length - 1] : unlocked[0] ?? 0;
          };
          draftZones = {
            material: pick(0),
            consumable: pick(0),
            equipment: pick(0),
            rune: pick(3),
            gem: pick(4),
            commodity: pick(4),
          };
          zonesDirty = true;
          renderZones();
          toast("已按类型填入快捷分区（未保存），请核对后点击保存分区。", "info");
        }),
        ctxButton("保存分区", async () => {
          const res = await api.put("/storage/zones", {
            zones: draftZones,
            expected_revision: store.storage.revision,
          });
          zonesDirty = false;
          draftZones = { ...(res?.zones ?? draftZones) };
          toast("仓库分区已保存。", "ok");
          await ctx.loadStorage();
          await ctx.loadSettings();
        }, { primary: true }),
        zonesDirty ? el("span", { class: "muted small", text: "有未保存的分区修改" }) : null,
      ),
    );
  }

  function sourceSlots() {
    const pageSize = store.storage?.layout?.page_size || 50;
    return warehouseContainerSlots(store.snapshot?.snapshot, store.snapshot?.preview?.slots, transferSourceKind(direction), pageSize);
  }

  function renderTransfer() {
    const slots = sourceSlots();
    const validIndices = new Set(slots.map((s) => s.index));
    for (const index of [...selected]) {
      if (!validIndices.has(index)) selected.delete(index);
    }

    const directionSelect = el(
      "select",
      {
        on: {
          change: (event) => {
            direction = event.target.value;
            selected.clear();
            resetPreview();
            renderTransfer();
            renderPreview();
          },
        },
      },
      ...[
        { value: "deposit", label: "存入仓库（背包 → 仓库）" },
        { value: "withdraw", label: "取出仓库（仓库 → 背包）" },
        { value: "reshelve", label: "仓库内重分区（仓库 → 仓库）" },
      ].map((opt) => el("option", { value: opt.value, text: opt.label })),
    );
    directionSelect.value = direction;

    const lockedBox = el("input", {
      type: "checkbox",
      checked: includeLocked,
      on: {
        change: (event) => {
          includeLocked = event.target.checked;
          resetPreview();
          renderTransfer();
          renderPreview();
        },
      },
    });

    const zones = store.storage?.zones ?? {};
    const rows = slots.map((slot) => {
      const checked = selected.has(slot.index);
      const box = el("input", {
        type: "checkbox",
        checked,
        attrs: { "aria-label": `选择第 ${slot.index + 1} 格 ${slot.name}` },
        on: {
          change: (event) => {
            if (event.target.checked) selected.add(slot.index);
            else selected.delete(slot.index);
            resetPreview();
            renderPreview();
          },
        },
      });
      const targetText =
        direction === "withdraw"
          ? "背包"
          : slot.category && zones[slot.category] !== undefined
            ? `第 ${Number(zones[slot.category]) + 1} 页`
            : "未配置分区";
      return el(
        "tr",
        { class: checked && "is-selected" },
        el("td", {}, box),
        el("td", { text: `#${slot.index}（第 ${slot.index + 1} 格）` }),
        el("td", { text: slot.name }),
        el("td", { text: `×${slot.count}` }),
        el("td", { text: slot.categoryText }),
        el("td", { text: targetText }),
        el("td", { text: `${slot.locked ? "已锁定" : "未锁定"} · 仓库页码 ${slot.page + 1}` }),
      );
    });

    const previewBtn = ctxButton("生成预演", async () => {
      try {
        const result = await api.post("/storage/transfer/preview", {
          direction,
          indices: [...selected],
          include_locked: includeLocked,
        });
        previewData = result;
        previewSignature = selectionSignature();
        renderPreview();
      } catch (err) {
        previewData = null;
        previewSignature = null;
        renderPreview();
        throw err;
      }
    }, { primary: true });

    const selectAllUnlocked = el("button", {
      type: "button",
      class: "btn btn-ghost",
      text: "选择全部未锁定格",
      on: {
        click: () => {
          selected.clear();
          for (const slot of slots) {
            if (!slot.locked) selected.add(slot.index);
          }
          resetPreview();
          renderTransfer();
          renderPreview();
        },
      },
    });
    const clearSelection = el("button", {
      type: "button",
      class: "btn btn-ghost",
      text: "清空选择",
      on: {
        click: () => {
          selected.clear();
          resetPreview();
          renderTransfer();
          renderPreview();
        },
      },
    });

    replace(
      transferHost,
      el("h2", { text: "搬运选择与预演" }),
      el(
        "div",
        { class: "toolbar" },
        el("label", { class: "form-row" }, el("span", { text: "方向" }), directionSelect),
        el("label", { class: "form-row" }, lockedBox, el("span", { text: "允许手动选择锁定格（取消勾选则跳过锁定格）" })),
        el("span", { class: "muted small", text: `已选 ${selected.size} 格 · 源容器：${direction === "deposit" ? "背包" : "仓库"}` }),
        selectAllUnlocked,
        clearSelection,
      ),
      slots.length
        ? el(
            "div",
            { class: "table-wrap" },
            el(
              "table",
              { class: "table" },
              el(
                "thead",
                {},
                el("tr", {}, ...["选择", "格子", "物品", "数量", "分区类别", "目标", "状态"].map((head) => el("th", { text: head }))),
              ),
              el("tbody", {}, ...rows),
            ),
          )
        : el("p", { class: "muted", text: "源容器当前没有非空格子，或快照尚未读取。" }),
      el("div", { class: "form-actions" }, previewBtn),
    );
  }

  function renderPreview() {
    if (!previewData) {
      replace(previewHost);
      return;
    }
    const plan = previewData.plan ?? {};
    const summary = transferPlanSummary(plan);
    const stale = previewSignature !== selectionSignature();
    const names = new Map(sourceSlots().map((s) => [s.index, s.name]));

    const moveRows = (plan.moves ?? []).map((move, index) =>
      el(
        "tr",
        {},
        el("td", { text: String(index + 1) }),
        el("td", { text: `${names.get(move.from) ?? "物品"}（格 ${move.from}）` }),
        el("td", { text: `${move.to}` }),
        el("td", { text: `×${move.count}` }),
        el("td", { text: previewData.direction === "withdraw" ? "背包" : `第 ${move.page + 1} 页` }),
        el("td", { text: move.merge ? "合并入已有堆叠" : "放入空格" }),
      ),
    );

    const executeBtn = el("button", {
      type: "button",
      class: "btn btn-primary",
      text: "确认并执行搬运",
      disabled: stale || busy || summary.steps === 0,
      on: {
        click: async (event) => {
          if (busy || stale || summary.steps === 0 || !previewData) return;
          const node = event.currentTarget;
          const payload = {
            direction: previewData.direction,
            indices: [...selected],
            include_locked: includeLocked,
            confirm: true,
            plan_hash: previewData.plan_hash,
          };
          const ok = await confirmDialog({
            title: "确认执行仓库搬运",
            body: [
              transferDirectionText(payload.direction),
              `将按计划执行 ${summary.steps} 个步骤、共 ${summary.movedCount} 件物品。`,
              summary.leftoverCount > 0 ? `注意：目标页已满，预计有 ${summary.leftoverCount} 件物品留在源格。` : "",
              "执行前会完整备份存档目录；每一步执行后都会读回核对，不一致立即停止。",
            ].filter(Boolean),
            confirmText: "备份并执行",
          });
          if (!ok || busy) return;
          await ctx.run(node, async () => {
            busy = true;
            if (node) node.disabled = true;
            try {
              const receipt = await api.post("/storage/transfer/execute", payload);
              lastReceipt = receipt;
              toast(`搬运结果：${receiptTitle(receipt)}`, receipt.outcome === "ok" ? "ok" : "info");
              resetPreview();
              renderPreview();
              await refreshAll();
            } catch (err) {
              ctx.reportError(err);
            } finally {
              busy = false;
              if (node && node.isConnected) node.disabled = false;
            }
          });
        },
      },
    });

    const previewCard = el(
      "section",
      { class: "card" },
      el("h2", { text: "预演结果（未写入游戏）" }),
      stale ? el("p", { class: "banner banner-warn", text: "选择已改变，请重新生成预演后再执行。" }) : null,
      el(
        "p",
        { class: "small", text: `步骤 ${summary.steps}（合并 ${summary.mergeSteps}、新格 ${summary.placeSteps}）· 预计搬运 ${summary.movedCount} 件 · 剩余 ${summary.leftoverCount} 件 · 目标页 ${summary.pages.map((p) => p + 1).join("、") || "—"}` },
      ),
      summary.leftoverCount > 0
        ? el("p", { class: "banner banner-warn", text: `目标页已满，${summary.leftoverCount} 件物品将留在源格（执行后回执状态为暂停）。` })
        : null,
      (previewData.skipped_locked ?? []).length
        ? el("p", { class: "banner", text: `已跳过锁定格：${previewData.skipped_locked.map((i) => `#${i}`).join("、")}` })
        : null,
      moveRows.length
        ? el(
            "div",
            { class: "table-wrap" },
            el(
              "table",
              { class: "table" },
              el("thead", {}, el("tr", {}, ...["步骤", "源物品", "目标格", "数量", "目标页", "方式"].map((h) => el("th", { text: h })))),
              el("tbody", {}, ...moveRows),
            ),
          )
        : el("p", { class: "muted", text: "没有可执行的搬运步骤。" }),
      el("div", { class: "form-actions" }, executeBtn),
    );
    const receiptCard = lastReceipt
      ? el(
          "section",
          { class: "card" },
          el("h2", { text: "最近执行回执" }),
          receiptView(lastReceipt),
          lastReceipt.pause_reason ? el("p", { class: "muted small", text: pauseReasonText(lastReceipt.pause_reason) }) : null,
        )
      : null;
    replace(previewHost, previewCard, receiptCard);
  }

  function renderReceipts() {
    const rows = receipts.slice(0, 10).map((receipt) =>
      el(
        "li",
        { class: "storage-receipt-item" },
        el("p", { class: "small", text: `${formatTime(receipt.finished_at ?? receipt.created_at)} · ${receipt.corrupt ? "回执损坏" : receiptTitle(receipt)}` }),
        receipt.detail ? el("p", { class: "muted small", text: receipt.detail }) : null,
      ),
    );
    replace(
      receiptsHost,
      el("h2", { text: "最近搬运回执" }),
      receipts.length ? el("ul", { class: "candidate-list" }, ...rows) : el("p", { class: "muted", text: `还没有仓库搬运回执（${transferOutcomeText("ok")}状态的执行会记录在此）。` }),
      el("p", { class: "muted small", text: "完整回执也可在顶部“回执”页查看。" }),
    );
  }

  function render() {
    renderToolbar();
    renderStatus();
    renderPages();
    renderZones();
    renderTransfer();
    renderPreview();
    renderReceipts();
  }

  ctx.onChange((change) => {
    if (change === "storage") {
      render();
    } else if (["snapshot", "state", "settings", "catalog"].includes(change)) {
      renderPages();
      renderTransfer();
      renderPreview();
    }
  });

  return {
    show() {
      if (ctx.connected()) {
        ctx.loadStorage();
        ctx.loadSnapshot();
        loadReceipts();
      }
      render();
    },
  };
}
