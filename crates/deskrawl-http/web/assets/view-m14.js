// 合成与工具页（扁平化架构，彻底消除三层子页签套娃）：
// 提供 4 个平级子页面挂载：合成与制作 / 技能与成长 / 神秘商人 / 拍卖与 Steam。

import { ensureQuickConsent } from "./consent.js";
import { button, confirmDialog, el, field, replace, select, toast } from "./dom.js";
import { submit } from "./writes.js";
import { receiptTitle } from "./logic.js";
import {
  AUCTION_CATEGORY_OPTIONS,
  STEAM_PRICING_OPTIONS,
  canSubmitManualPreview,
  manualPreviewCounts,
  manualSelectionPayload,
  merchantPlanSummary,
  parseIntClamped,
  parseKeyList,
} from "./m14-logic.js";
import { createM16Sections } from "./view-m16.js";

export function createM14(ctx) {
  const { api } = ctx;
  let overview = null;
  let overviewError = null;
  let auctionStatus = null;
  let lastPreview = null;
  let selectedBagSlots = new Set();
  let storageExtraText = "";
  let alsoSteamManual = false;

  const m16 = createM16Sections(ctx, null, { mount: false });
  const cubeCard = el("section", { class: "card", attrs: { "aria-label": "魔盒合成" } });
  const growthCard = el("section", { class: "card", attrs: { "aria-label": "天赋与生活技能" } });
  const merchantPlanCard = el("section", { class: "card", attrs: { "aria-label": "神秘商人规划" } });
  const autoAuctionCard = el("section", { class: "card", attrs: { "aria-label": "拍卖自动上传" } });
  const manualAuctionCard = el("section", { class: "card", attrs: { "aria-label": "手动上架交易所" } });
  const auctionConfigCard = el("section", { class: "card", attrs: { "aria-label": "拍卖规则设置" } });

  async function refreshOverview() {
    overviewError = null;
    try {
      const [ov, st] = await Promise.all([api.get("/m14/overview"), api.get("/m14/auction/status")]);
      overview = ov;
      auctionStatus = st;
    } catch (err) {
      overviewError = err?.info?.message || err?.message || "读取工具状态失败";
      if (!(err?.info?.code === "not_connected")) {
        ctx.reportError(err);
      }
    } finally {
      renderAll();
    }
  }

  function s() {
    return overview?.settings || {};
  }

  async function ensureSettingEnabled(flagKey, actionName) {
    if (s()[flagKey] === true) return;
    await api.put("/m14/settings", { settings: { [flagKey]: true }, confirm_risk: true });
    await refreshOverview();
  }

  // ---- 1. 魔盒合成（宝石 / 符文 / 装备） ----
  function renderCubeCard() {
    const cur = s();
    const gates = overview?.gates || {};
    const runCube = (kind, flagKey, label) =>
      button(
        `一键合成${label}`,
        (e) =>
          ctx.run(e.currentTarget, async () => {
            const ok = await ensureQuickConsent({
              actionName: `魔盒${label}合成`,
              details: ["自动识别可合成配方（含 3 合 1），已锁定/已穿戴装备默认保护，执行前自动备份存档。"],
            });
            if (!ok) return;
            await ensureSettingEnabled(flagKey, `${label}合成`);
            let res = await api.post("/m14/cube/run", { kind, max_batches: 1, confirm_risk: true });
            const first = res?.batches?.[0];
            if (first?.status === "needs_unlock" && Array.isArray(first.unlock_items) && first.unlock_items.length > 0) {
              const okUnlock = await confirmDialog({
                title: `解锁 ${first.unlock_items.length} 件锁定物品并合成？`,
                body: ["已开启“允许消耗锁定物品”，将逐件解锁并备份后完成本轮合成。"],
                confirmText: "解锁并合成",
                danger: true,
              });
              if (!okUnlock) {
                await refreshOverview();
                return;
              }
              for (const item of first.unlock_items) {
                const rec = await submit(api, "/inventory/unlock", { mode: "apply", items: [item] });
                if (rec.outcome !== "ok") {
                  toast(`解锁未成功：${receiptTitle(rec)}`, "error");
                  await refreshOverview();
                  return;
                }
              }
              res = await api.post("/m14/cube/run", { kind, max_batches: 1, confirm_risk: true });
            }
            toast(`${label}合成完成（${res.status}）`, "ok");
            await refreshOverview();
          }),
        { kind: "primary", disabled: !ctx.connected() },
      );

    // 合成高级选项（默认折叠）
    const consumeLockedCb = el("input", { type: "checkbox", checked: cur.cube_consume_locked === true });
    const ruleMatchCb = el("input", { type: "checkbox", checked: cur.cube_rule_matched_participate === true });
    const skipRunes = el("input", { type: "text", value: (cur.cube_skip_rune_bases || []).join(", "), placeholder: "逗号分隔符文名" });
    const maxOutRarity = el("input", { type: "text", value: cur.cube_max_output_rarity ?? "", placeholder: "留空不限，例如 Legendary" });
    const saveAdvBtn = button("保存合成选项", (e) =>
      ctx.run(e.currentTarget, async () => {
        const turningOnConsume = cur.cube_consume_locked !== true && consumeLockedCb.checked;
        if (turningOnConsume) {
          const ok = await ensureQuickConsent({ actionName: "允许合成消耗已锁定物品" });
          if (!ok) return;
        }
        await api.put("/m14/settings", {
          settings: {
            cube_consume_locked: consumeLockedCb.checked,
            cube_rule_matched_participate: ruleMatchCb.checked,
            cube_skip_rune_bases: parseKeyList(skipRunes.value),
            cube_max_output_rarity: maxOutRarity.value.trim() || null,
          },
          confirm_risk: turningOnConsume,
        });
        toast("合成选项已保存。", "ok");
        await refreshOverview();
      }),
    );

    const pendingState = overview?.pending?.state;
    replace(
      cubeCard,
      el(
        "div",
        { class: "dash-card-head" },
        el("h2", { text: "魔盒一键合成" }),
        button("刷新", () => refreshOverview(), { iconName: "refresh", kind: "ghost" }),
      ),
      el("p", { class: "muted small", text: "在主城即可一键合成背包里的宝石、符文或装备（默认跳过已锁定与已穿戴装备）。" }),
      overviewError ? el("p", { class: "banner banner-warn small", text: overviewError }) : null,
      gates.reason ? el("p", { class: "banner banner-warn small", text: `当前提示：${gates.reason}` }) : null,
      el(
        "div",
        { class: "button-row" },
        runCube("gem", "gem_cube_enabled", "宝石"),
        runCube("rune", "rune_cube_enabled", "符文"),
        runCube("equip", "equip_cube_enabled", "装备"),
      ),
      pendingState && pendingState !== "absent"
        ? el(
            "div",
            { class: "button-row" },
            el("span", { class: "banner banner-warn small", text: `存在未闭环合成状态（${pendingState}）` }),
            button("核对并清除状态", (e) =>
              ctx.run(e.currentTarget, async () => {
                const res = await api.post("/m14/pending/clear", { kind: "cube", confirm_risk: true });
                toast(res.cleared ? "已清除陈旧合成状态。" : "无需清除。", "ok");
                await refreshOverview();
              }),
            ),
          )
        : null,
      el(
        "details",
        { class: "advanced-fold" },
        el("summary", { text: "进阶：合成过滤与锁定规则" }),
        el("label", { class: "check" }, ruleMatchCb, el("span", { text: "命中保护规则的物品也参与合成" })),
        el("label", { class: "check" }, consumeLockedCb, el("span", { text: "允许解锁并消耗已锁定物品" })),
        el("div", { class: "dash-inline-fields" }, field("跳过的符文列表", skipRunes), field("最高产出品质限制", maxOutRarity)),
        el("div", { class: "form-actions" }, saveAdvBtn),
      ),
    );
  }

  // ---- 2. 天赋与生活技能自动学习 ----
  function renderGrowthCard() {
    const cur = s();
    const runGrowth = (scope, flagKey, label) =>
      button(
        `一键应用${label}`,
        (e) =>
          ctx.run(e.currentTarget, async () => {
            const ok = await ensureQuickConsent({
              actionName: `应用${label}预设`,
              details: [scope === "talent" ? "仅加点不洗点，点数不足自动停。" : "按金币保留下限学习生活技能。"],
            });
            if (!ok) return;
            await ensureSettingEnabled(flagKey, `${label}预设`);
            const res = await api.post("/m14/growth/run", { scope, confirm_risk: true });
            toast(`${label}执行完成（${res.status}）`, "ok");
            await refreshOverview();
          }),
        { kind: "primary", disabled: !ctx.connected() },
      );

    const maxPoints = el("input", { type: "number", value: String(cur.talent_max_points ?? 70), attrs: { min: "1", max: "70" } });
    const lifeReserve = el("input", { type: "number", value: String(cur.life_skill_reserve_gold ?? 0), attrs: { min: "0" } });
    const lifePlan = el("input", { type: "text", value: (cur.life_skill_plan || []).join(", "), placeholder: "逗号分隔生活技能名" });
    const talentJson = el("textarea", { rows: 3 });
    talentJson.value = JSON.stringify(cur.talent_plan || {});

    replace(
      growthCard,
      el("h2", { text: "天赋与生活技能预设" }),
      el("p", { class: "muted small", text: "配置好方案后点击下方按钮即可自动加点或学习，执行前自动备份存档。" }),
      el("div", { class: "button-row" }, runGrowth("talent", "talent_preset_enabled", "天赋"), runGrowth("life_skill", "life_skill_enabled", "生活技能")),
      el(
        "details",
        { class: "advanced-fold" },
        el("summary", { text: "配置天赋点与生活技能方案" }),
        el("div", { class: "dash-inline-fields" }, field("单职业天赋点数上限 (1–70)", maxPoints), field("生活技能保留金币", lifeReserve)),
        field("生活技能优先顺序（逗号分隔）", lifePlan),
        field("天赋方案（JSON）", talentJson, "示例：{\"default\":[\"keyA\",\"keyB\"]}"),
        button("保存成长方案", (e) =>
          ctx.run(e.currentTarget, async () => {
            const nextTalent = JSON.parse(talentJson.value || "{}");
            await api.put("/m14/settings", {
              settings: {
                talent_max_points: parseIntClamped(maxPoints.value, 1, 70, 70),
                talent_plan: nextTalent,
                life_skill_reserve_gold: parseIntClamped(lifeReserve.value, 0, Number.MAX_SAFE_INTEGER, 0),
                life_skill_plan: parseKeyList(lifePlan.value),
              },
              confirm_risk: false,
            });
            toast("成长方案已保存。", "ok");
            await refreshOverview();
          }),
        ),
      ),
    );
  }

  // ---- 3. 神秘商人碎片只读规划（作为辅助折卡片） ----
  function renderMerchantPlanCard() {
    const shards = el("input", { type: "number", value: "0", attrs: { min: "0" } });
    const tier = el("input", { type: "number", value: "0", attrs: { min: "0", max: "4" } });
    const unlockedCb = el("input", { type: "checkbox", checked: true });
    const summaryBox = el("div", { class: "muted small", attrs: { "aria-live": "polite" }, text: "输入当前碎片数即可测算预计购买批次（只读，不扣货币）。" });

    replace(
      merchantPlanCard,
      el(
        "details",
        { class: "advanced-fold" },
        el("summary", { text: "辅助工具：灵魂碎片消费测算（只读）" }),
        el("div", { class: "dash-inline-fields" }, field("当前灵魂碎片", shards), field("圣匣等级 (0–4)", tier)),
        el("label", { class: "check" }, unlockedCb, el("span", { text: "已在游戏内解锁神秘商人" })),
        button("测算购买方案", (e) =>
          ctx.run(e.currentTarget, async () => {
            const plan = await api.post("/m14/merchant/plan", {
              shards: parseIntClamped(shards.value, 0, Number.MAX_SAFE_INTEGER, 0),
              relic_tier: parseIntClamped(tier.value, 0, 4, 0),
              unlocked: unlockedCb.checked,
              manual_trigger: true,
            });
            replace(summaryBox, el("p", { text: merchantPlanSummary(plan) }));
          }),
        ),
        summaryBox,
      ),
    );
  }

  // ---- 4. 拍卖行与 Steam 联动 ----
  function renderAuctionSection() {
    const cur = s();
    const st = auctionStatus || {};
    const cands = Array.isArray(st.candidates) ? st.candidates : [];
    const counts = st.open_counts || {};

    // 拍卖类别与自动开关设置
    const allowedNow = new Set(cur.auction_allowed_categories || []);
    const catInputs = new Map();
    const catBox = el("div", { class: "dash-check-chips" });
    for (const opt of AUCTION_CATEGORY_OPTIONS) {
      const cb = el("input", { type: "checkbox", checked: allowedNow.has(opt.value) });
      catInputs.set(opt.value, cb);
      catBox.append(el("label", { class: "quick-choice" }, cb, el("span", { text: opt.label })));
    }
    const pricingSelect = select(STEAM_PRICING_OPTIONS, cur.steam_pricing_mode || "lowest_listing", null);
    const forceKeep = el("input", { type: "text", value: (cur.auction_force_keep || []).join(", "), placeholder: "不想被自动上架的物品名（逗号分隔）" });

    replace(
      auctionConfigCard,
      el("h3", { text: "自动上传名单与定价设置" }),
      el("p", { class: "muted small", text: "勾选允许自动上传到交易所的高价值物品类别：" }),
      catBox,
      el("div", { class: "dash-inline-fields" }, field("Steam 自动定价方式", pricingSelect), field("强制保留（永不上传）", forceKeep)),
      button(
        "保存拍卖设置",
        (e) =>
          ctx.run(e.currentTarget, async () => {
            const newCats = AUCTION_CATEGORY_OPTIONS.map((o) => o.value).filter((v) => catInputs.get(v).checked);
            await api.put("/m14/settings", {
              settings: {
                auction_allowed_categories: newCats,
                auction_force_keep: parseKeyList(forceKeep.value),
                steam_pricing_mode: pricingSelect.value,
              },
              confirm_risk: false,
            });
            toast("拍卖设置已保存。", "ok");
            await refreshOverview();
          }),
        { kind: "primary" },
      ),
    );

    replace(
      autoAuctionCard,
      el("h3", { text: "游戏拍卖行自动上传" }),
      st.frozen ? el("p", { class: "banner banner-error small", text: `已暂停：${st.frozen_reason || "请检查操作记录"}` }) : null,
      el("p", {
        class: "muted small",
        text: `处理中 ${counts.upload_pending ?? 0} · 待挂 Steam ${counts.awaiting_steam_intents ?? 0} · 活跃卖单 ${counts.active_steam_orders ?? 0}`,
      }),
      el(
        "div",
        { class: "button-row" },
        button(
          "执行一轮自动上传",
          (e) =>
            ctx.run(e.currentTarget, async () => {
              const ok = await ensureQuickConsent({
                actionName: "执行一轮游戏拍卖行上传",
                details: ["只上传已勾选允许类别中的未锁定高价值物品。"],
              });
              if (!ok) return;
              const res = await api.post("/m14/auction/run", { confirm_risk: true, max_items: 1 });
              toast(`拍卖上传完成（${res.status}）`, "ok");
              await refreshOverview();
            }),
          { kind: "primary", disabled: !ctx.connected() },
        ),
        button("刷新状态", (e) => ctx.run(e.currentTarget, refreshOverview), { iconName: "refresh" }),
      ),
    );

    // 手动多选上架
    const selBox = el("div", { class: "dash-check-chips" });
    for (const c of cands) {
      const cb = el("input", {
        type: "checkbox",
        checked: selectedBagSlots.has(c.slot_index),
        on: {
          change: () => {
            if (cb.checked) selectedBagSlots.add(c.slot_index);
            else selectedBagSlots.delete(c.slot_index);
          },
        },
      });
      selBox.append(el("label", { class: "quick-choice" }, cb, el("span", { text: `格${c.slot_index + 1} · ${c.base_item_key || c.uid}` })));
    }
    const storageInput = el("input", {
      type: "text",
      value: storageExtraText,
      placeholder: "可选：附加仓库格号，如 0, 3",
      on: { input: (e) => { storageExtraText = e.currentTarget.value; } },
    });
    const autoRetrieveCb = el("input", { type: "checkbox", checked: true });
    const steamCb = el("input", {
      type: "checkbox",
      checked: alsoSteamManual,
      on: { change: () => { alsoSteamManual = steamCb.checked; } },
    });
    const previewBox = el("div", { class: "muted small", attrs: { "aria-live": "polite" } });
    const renderPreviewDetail = () => {
      if (!lastPreview) {
        replace(previewBox, el("p", { text: "勾选物品后点「预览并准备上架」。" }));
        return;
      }
      const countsP = manualPreviewCounts(lastPreview);
      const check = canSubmitManualPreview(lastPreview, Date.now());
      replace(
        previewBox,
        el("p", { text: `可上架 ${countsP.eligible} 件 · 跳过 ${countsP.blocked} 件 · ${check.ok ? "可立即提交" : check.reason}` }),
      );
    };
    renderPreviewDetail();

    replace(
      manualAuctionCard,
      el("h3", { text: "手动多选上架交易所" }),
      cands.length ? selBox : el("p", { class: "muted small", text: "连接游戏并读取背包后可在此勾选物品。" }),
      el("div", { class: "dash-inline-fields" }, field("附加仓库格号", storageInput)),
      el("div", { class: "dash-toggles" },
        el("label", { class: "check" }, autoRetrieveCb, el("span", { text: "自动先从仓库取回物品" })),
        el("label", { class: "check" }, steamCb, el("span", { text: "同时联动挂到 Steam 市场" })),
      ),
      el(
        "div",
        { class: "button-row" },
        button("预览上架清单", (e) =>
          ctx.run(e.currentTarget, async () => {
            const selections = Array.from(selectedBagSlots).map((index) => ({ container: "inventory", index }));
            for (const tok of parseKeyList(storageExtraText)) {
              const n = Number.parseInt(tok, 10);
              if (Number.isInteger(n) && n >= 0) selections.push({ container: "storage", index: n });
            }
            const payload = manualSelectionPayload(selections, alsoSteamManual, autoRetrieveCb.checked);
            lastPreview = await api.post("/m14/manual-auction/preview", payload);
            toast("已生成上架预览（60 秒内有效）。", "ok");
            renderPreviewDetail();
          }),
        ),
        button(
          "确认上架",
          (e) =>
            ctx.run(e.currentTarget, async () => {
              const check = canSubmitManualPreview(lastPreview, Date.now());
              if (!check.ok) {
                toast(check.reason, "warn");
                return;
              }
              const ok = await ensureQuickConsent({
                actionName: "提交手动上架到交易所",
                details: [lastPreview.also_sell_steam ? "已勾选同时挂到 Steam 市场。" : "仅上传到游戏拍卖行。"],
              });
              if (!ok) return;
              const res = await api.post("/m14/manual-auction/submit", {
                preview_id: lastPreview.preview_id,
                confirm_risk: true,
              });
              toast(`上架提交完成（${res.status}）`, "ok");
              lastPreview = null;
              renderPreviewDetail();
              await refreshOverview();
            }),
          { kind: "primary" },
        ),
      ),
      previewBox,
    );
  }

  function renderAll() {
    renderCubeCard();
    renderGrowthCard();
    renderMerchantPlanCard();
    renderAuctionSection();
  }

  renderAll();

  return {
    cards: {
      cubeCard,
      growthCard,
      merchantPlanCard,
      autoAuctionCard,
      manualAuctionCard,
      auctionConfigCard,
    },
    refreshOverview,
    mountCraft(panel) {
      replace(panel, el("div", { class: "two-col-grid" }, m16.sections.craftCard, cubeCard), m16.sections.resultBox);
      return {
        show() {
          refreshOverview();
          if (ctx.connected()) m16.refresh();
        },
        hide() {},
      };
    },
    mountSkills(panel) {
      replace(panel, el("div", { class: "stack" }, m16.sections.skillCard, growthCard));
      return {
        show() {
          refreshOverview();
          if (ctx.connected()) m16.refresh();
        },
        hide() {},
      };
    },
    mountMerchant(panel) {
      replace(panel, el("div", { class: "stack" }, m16.sections.merchantCard, merchantPlanCard));
      return {
        show() {
          refreshOverview();
          if (ctx.connected()) m16.refresh();
        },
        hide() {},
      };
    },
    mountTrade(panel, createSteamFn) {
      const steamHost = el("div", { class: "stack" });
      const steamView = createSteamFn(steamHost);
      const auctionFold = el(
        "details",
        { class: "advanced-fold" },
        el("summary", { text: "游戏内拍卖行上传与自动联动（进阶）" }),
        el("div", { class: "stack" }, auctionConfigCard, el("div", { class: "two-col-grid" }, autoAuctionCard, manualAuctionCard)),
      );
      replace(panel, steamHost, auctionFold);
      return {
        show() {
          steamView?.show?.();
          refreshOverview();
        },
        hide() {
          steamView?.hide?.();
        },
      };
    },
  };
}
