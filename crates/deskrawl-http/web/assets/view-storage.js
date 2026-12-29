// 仓库整理页：一键智能分区与存入、后台自动整理、页卡片、明细搬运与回执。

import { enableOnlineWrites, ensureDragReady, ensureQuickConsent } from "./consent.js";
import { button, el, field, replace, toast } from "./dom.js";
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
  const quickCard = el("section", { class: "card storage-quick-card" });
  const statusHost = el("div", { class: "messages", attrs: { "aria-live": "polite" } });
  const pagesHost = el("div", { class: "storage-pages" });
  const zonesHost = el("section", { class: "card storage-zones" });
  const transferHost = el("section", { class: "card storage-transfer" });
  const previewHost = el("div", { class: "storage-preview" });
  const receiptsHost = el("section", { class: "card storage-receipts" });

  replace(root, toolbar, statusHost, quickCard, pagesHost, zonesHost, transferHost, previewHost, receiptsHost);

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

  async function quickAutoPartitionAndSave() {
    const pages = store.storage?.layout?.pages ?? [];
    const unlocked = pages
      .filter((p) => p.unlocked)
      .map((p) => p.index)
      .sort((a, b) => a - b);
    if (!unlocked.length) {
      toast("暂无已解锁仓库页。", "warn");
      return;
    }
    const pick = (target) => {
      const le = unlocked.filter((i) => i <= target);
      return le.length ? le[le.length - 1] : unlocked[0];
    };
    const nextZones = {
      material: pick(0),
      consumable: pick(0),
      equipment: pick(0),
      rune: pick(Math.min(3, unlocked.length - 1)),
      gem: pick(Math.min(4, unlocked.length - 1)),
      commodity: pick(Math.min(4, unlocked.length - 1)),
    };
    const res = await api.put("/storage/zones", {
      zones: nextZones,
      expected_revision: store.storage.revision,
    });
    zonesDirty = false;
    draftZones = { ...(res?.zones ?? nextZones) };
    toast("已按物品类型自动分配仓库页并保存！", "ok");
    await ctx.loadStorage();
    await ctx.loadSettings();
  }

  async function quickDepositAllUnlocked() {
    if (!ctx.connected()) return;
    const bagSlots = warehouseContainerSlots(
      store.snapshot?.snapshot,
      store.snapshot?.preview?.slots,
      "inventory",
      store.storage?.layout?.page_size || 50,
    );
    const unlockedIndices = bagSlots.filter((s) => !s.locked).map((s) => s.index);
    if (!unlockedIndices.length) {
      toast("背包里没有需要存入的未锁定物品。", "info");
      return;
    }
    const ok = await ensureQuickConsent({
      actionName: `按分区存入背包中的 ${unlockedIndices.length} 格未锁定物品`,
      details: ["将自动按下方仓库分区归类存入，已锁定物品保持在背包不动。"],
    });
    if (!ok) return;
    await ensureDragReady(api);
    const preview = await api.post("/storage/transfer/preview", {
      direction: "deposit",
      indices: unlockedIndices,
      include_locked: false,
    });
    const summary = transferPlanSummary(preview?.plan ?? {});
    if (summary.steps === 0) {
      toast("当前目标仓库页已满或无需搬运。", "info");
      return;
    }
    const receipt = await api.post("/storage/transfer/execute", {
      direction: "deposit",
      indices: unlockedIndices,
      include_locked: false,
      confirm: true,
      plan_hash: preview.plan_hash,
    });
    lastReceipt = receipt;
    toast(
      receipt.outcome === "ok"
        ? `已按分区存入 ${receipt.moved_count ?? summary.movedCount} 件物品！`
        : `搬运结果：${receiptTitle(receipt)}`,
      receipt.outcome === "ok" ? "ok" : "info",
    );
    await refreshAll();
  }

  function renderToolbar() {
    replace(
      toolbar,
      ctxButton("刷新仓库", refreshAll),
      el("span", { class: "muted small", text: "执行搬运会自动备份本地存档；可在下方一键归类存入，或手动勾选明细。" }),
    );
  }

  function renderQuickCard() {
    const data = store.storage;
    if (!ctx.connected() || !data) {
      replace(quickCard);
      return;
    }
    const st = store.settings?.settings?.storage ?? {};
    const autoCb = el("input", {
      type: "checkbox",
      checked: st.auto_organize === true,
      on: {
        change: async (e) => {
          const checked = e.currentTarget.checked;
          if (checked) {
            const ok = await ensureQuickConsent({
              actionName: "开启后台自动整理仓库",
              details: ["将定时自动把宝石/符文及背包富余装备存入对应分区页。"],
            });
            if (!ok) {
              e.currentTarget.checked = false;
              return;
            }
            await ensureDragReady(api);
          }
          await ctx.run(e.currentTarget, async () => {
            const settings = store.settings ?? (await api.get("/settings"));
            await api.post("/settings", {
              settings: {
                ...settings.settings,
                storage: {
                  ...settings.settings.storage,
                  auto_organize: checked,
                },
              },
              expected_revision: settings.revision,
            });
            toast(checked ? "已开启后台自动整理仓库。" : "已关闭后台自动整理。", "ok");
            await ctx.loadSettings();
            await ctx.loadStorage();
          });
        },
      },
    });
    replace(
      quickCard,
      el(
        "div",
        { class: "dash-card-head" },
        el("h2", { text: "一键整理仓库" }),
        el("label", { class: "check" }, autoCb, el("span", { text: "开启后台定时自动存宝石/符文" })),
      ),
      el(
        "div",
        { class: "button-row" },
        ctxButton("一键将背包未锁定物品按分区存入", quickDepositAllUnlocked, { primary: true }),
        ctxButton("一键智能分区（自动分配装备/符文/宝石页）", quickAutoPartitionAndSave),
      ),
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
    if (data.online && !data.allow_online) {
      items.push(
        el(
          "div",
          { class: "banner banner-warn write-blockers" },
          el("span", { text: "当前是在线角色（默认只读），开启权限后即可整理和搬运仓库。" }),
          button("一键开启在线操作", (e) => ctx.run(e.currentTarget, () => enableOnlineWrites(ctx)), { kind: "primary" }),
        ),
      );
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
      el("p", { class: "muted small", text: "保存时校验页号存在；未解锁页在预览与执行前拒绝。修改分区后建议重新预览。" }),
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
          "details",
          { class: "advanced-fold auto-organize-fold" },
          el("summary", { text: "高级：后台自动整理（默认关闭）" }),
          el(
            "div",
            { class: "auto-organize" },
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

    const previewBtn = ctxButton("预览搬运", async () => {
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
      el("h2", { text: "选择要搬动的物品" }),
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
        : el("p", { class: "muted", text: "这里暂时没有物品，或还在读取中。" }),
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
          const ok = await ensureQuickConsent({
            actionName: `${transferDirectionText(payload.direction)}（共 ${summary.movedCount} 件）`,
            details: [
              summary.leftoverCount > 0 ? `目标页空间不足，预计有 ${summary.leftoverCount} 件留在原处。` : "",
            ],
          });
          if (!ok || busy) return;
          await ctx.run(node, async () => {
            busy = true;
            if (node) node.disabled = true;
            try {
              await ensureDragReady(api);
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
      el("h2", { text: "预览结果（未写入游戏）" }),
      stale ? el("p", { class: "banner banner-warn", text: "选择已改变，请重新预览搬运后再执行。" }) : null,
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
    renderQuickCard();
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
      renderQuickCard();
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
