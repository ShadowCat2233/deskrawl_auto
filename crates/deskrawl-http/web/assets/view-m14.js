// M14 页：合成与成长预设（D-016 备份 + 只核验不重发）、神秘商人只读规划、拍卖上传与手动多选上架。
// 所有写开关默认关闭；任何开启风险开关或手动写入均弹风险确认框并传 confirm_risk: true。

import { button, confirmDialog, el, field, replace, select, toast } from "./dom.js";
import { submit } from "./writes.js";
import { receiptTitle } from "./logic.js";
import {
  AUCTION_CATEGORY_OPTIONS,
  M14_RISK_TEXT,
  M14_SWITCH_LABELS,
  STEAM_PRICING_OPTIONS,
  canSubmitManualPreview,
  manualPreviewCounts,
  manualSelectionPayload,
  m14SwitchPatchValid,
  merchantPlanSummary,
  newlyEnabledM14Switches,
  parseIntClamped,
  parseKeyList,
} from "./m14-logic.js";
import { createM16Sections } from "./view-m16.js";

export function createM14(ctx, root) {
  const { api } = ctx;
  let overview = null;
  let auctionStatus = null;
  let lastPreview = null;
  let lastOpResult = null;
  let selectedBagSlots = new Set();
  let storageExtraText = "";
  let alsoSteamManual = false;

  const statusBanner = el("div", {});
  const settingsCard = el("section", { class: "card", attrs: { "aria-label": "M14 开关与配置" } });
  const cubeGrowthCard = el("section", { class: "card", attrs: { "aria-label": "合成与成长执行" } });
  const merchantCard = el("section", { class: "card", attrs: { "aria-label": "神秘商人只读规划" } });
  const autoAuctionCard = el("section", { class: "card", attrs: { "aria-label": "拍卖自动上传与状态" } });
  const manualAuctionCard = el("section", { class: "card", attrs: { "aria-label": "手动多选上架交易所" } });
  const m16Host = el("div", { class: "stack", attrs: { "aria-label": "M16 宝石制作与技能预设扩展" } });
  const m16Sections = createM16Sections(ctx, m16Host);

  replace(
    root,
    el(
      "p",
      { class: "banner" },
      el("span", {
        text: `M14 写操作全部默认关闭，遵循 D-016 每次写入前完整备份与「只核验不重发」。风险确认文案：${M14_RISK_TEXT}。神秘商人当前仅提供只读规划（plan_only），不会自动购买；仓库物品需先手动取回背包再上架。`,
      }),
    ),
    statusBanner,
    el(
      "div",
      { class: "settings-layout" },
      el("div", {}, settingsCard, cubeGrowthCard, merchantCard),
      el("div", {}, autoAuctionCard, manualAuctionCard),
    ),
    m16Host,
  );

  async function refreshAll() {
    overview = await api.get("/m14/overview");
    auctionStatus = await api.get("/m14/auction/status");
    renderAll();
  }

  function currentM14Settings() {
    return overview?.settings || {};
  }

  function renderBanner() {
    const gates = overview?.gates || {};
    const pending = overview?.pending || { state: "absent" };
    const frozen = auctionStatus?.frozen === true;
    replace(
      statusBanner,
      el(
        "div",
        { class: frozen ? "banner error" : "banner", attrs: { role: "status" } },
        el("p", {
          text: `连接状态：${overview?.connected ? "已连接游戏" : "未连接游戏"} · M14 白名单可用：${overview?.actions_m14_available ? "是" : "否"} · 门状态：${gates.reason || "通过"} · 合成在途标记：${pending.state}`,
        }),
        frozen
          ? el("p", { text: `拍卖上传/出售已冻结：${auctionStatus.frozen_reason || "请检查三层日志文件"}`, class: "error" })
          : null,
      ),
    );
  }

  function renderSettingsCard() {
    const s = currentM14Settings();
    const ms = s.merchant_strategy || {};

    const switchInputs = {};
    const switchRows = el("div", { class: "form-grid" });
    for (const key of Object.keys(M14_SWITCH_LABELS)) {
      const input = el("input", { type: "checkbox" });
      input.checked = s[key] === true;
      switchInputs[key] = input;
      switchRows.append(field(M14_SWITCH_LABELS[key], input, "默认关闭；开启需 confirm_risk"));
    }

    const maxPoints = el("input", { type: "number", value: String(s.talent_max_points ?? 70), attrs: { min: "1", max: "70" } });
    const talentJson = el("textarea", { rows: 3 });
    talentJson.value = JSON.stringify(s.talent_plan || {});
    const lifeReserve = el("input", { type: "number", value: String(s.life_skill_reserve_gold ?? 0), attrs: { min: "0" } });
    const lifePlan = el("input", { type: "text", value: (s.life_skill_plan || []).join(", ") });
    const retRatio = el("input", { type: "number", value: String(ms.return_town_ratio_pct ?? 85), attrs: { min: "0", max: "100" } });
    const resRatio = el("input", { type: "number", value: String(ms.reserve_ratio_pct ?? 0), attrs: { min: "0", max: "100" } });
    const slotCounts = el("textarea", { rows: 2 });
    slotCounts.value = JSON.stringify(ms.slot_counts || {});

    // 七类允许类别勾选框。
    const allowedNow = new Set(s.auction_allowed_categories || []);
    const catInputs = new Map();
    const catBox = el("div", { class: "checkbox-grid" });
    for (const opt of AUCTION_CATEGORY_OPTIONS) {
      const cb = el("input", { type: "checkbox" });
      cb.checked = allowedNow.has(opt.value);
      catInputs.set(opt.value, cb);
      catBox.append(el("label", {}, cb, ` ${opt.label}`));
    }

    const forceKeep = el("textarea", { rows: 2 });
    forceKeep.value = (s.auction_force_keep || []).join(", ");
    const pricingSelect = select(STEAM_PRICING_OPTIONS, s.steam_pricing_mode || "lowest_listing", null);

    // 合成高级选项：规则命中是否参与、跳过合成的符文、最高产出品质。
    const ruleMatchCb = el("input", { type: "checkbox" });
    ruleMatchCb.checked = s.cube_rule_matched_participate === true;
    const skipRunes = el("input", { type: "text", value: (s.cube_skip_rune_bases || []).join(", ") });
    const maxOutRarity = el("input", {
      type: "text",
      value: s.cube_max_output_rarity ?? "",
      placeholder: "留空不限制，例如 Legendary",
    });

    const saveBtn = button(
      "保存 M14 配置",
      (e) =>
        ctx.run(e.currentTarget, async () => {
          const patch = {};
          for (const [key, input] of Object.entries(switchInputs)) {
            if (input.checked !== (s[key] === true)) patch[key] = input.checked;
          }
          const nextTalent = JSON.parse(talentJson.value || "{}");
          const nextSlotCounts = JSON.parse(slotCounts.value || "{}");
          const maxPts = parseIntClamped(maxPoints.value, 1, 70, 70);
          const newCats = AUCTION_CATEGORY_OPTIONS.map((o) => o.value).filter((v) => catInputs.get(v).checked);
          patch.talent_max_points = maxPts;
          patch.talent_plan = nextTalent;
          patch.life_skill_reserve_gold = parseIntClamped(lifeReserve.value, 0, Number.MAX_SAFE_INTEGER, 0);
          patch.life_skill_plan = parseKeyList(lifePlan.value);
          patch.auction_allowed_categories = newCats;
          patch.auction_force_keep = parseKeyList(forceKeep.value);
          patch.steam_pricing_mode = pricingSelect.value;
          patch.cube_rule_matched_participate = ruleMatchCb.checked;
          patch.cube_skip_rune_bases = parseKeyList(skipRunes.value);
          patch.cube_max_output_rarity = maxOutRarity.value.trim() || null;
          patch.merchant_strategy = {
            merchant_enabled: ms.merchant_enabled === true,
            return_town_ratio_pct: parseIntClamped(retRatio.value, 0, 100, 85),
            reserve_ratio_pct: parseIntClamped(resRatio.value, 0, 100, 0),
            slot_counts: nextSlotCounts,
          };

          const labels = newlyEnabledM14Switches(s, patch);
          let confirmRisk = false;
          if (labels.length > 0) {
            confirmRisk = await confirmDialog({
              title: `开启风险开关：${labels.join("、")}`,
              body: [
                M14_RISK_TEXT,
                "涉及 Steam 自动出售时，开启即进行真实 Steam 会话/账号核验并写入库存基线；上架可能产生真实市场挂牌与手机确认。",
              ],
              confirmText: "我已了解风险，确认开启",
              danger: true,
            });
            if (!confirmRisk) return;
          }
          const check = m14SwitchPatchValid(s, patch, confirmRisk);
          if (!check.ok) {
            toast(check.reason, "warn");
            return;
          }
          await api.put("/m14/settings", { settings: patch, confirm_risk: confirmRisk });
          toast("M14 配置已保存", "ok");
          await refreshAll();
        }),
      { iconName: "check", kind: "primary" },
    );

    replace(
      settingsCard,
      el("h2", { text: "开关与名单（默认全关，七类默认空）" }),
      switchRows,
      el("h3", { text: "合成高级选项" }),
      el("label", { class: "check" }, ruleMatchCb, el("span", { text: "命中已启用规则的物品也参与合成（默认排除，防误消耗）" })),
      field("跳过合成的符文基础资源键（逗号分隔，仅符文合成生效）", skipRunes),
      field("最高产出品质常量名（留空不限制；超出上限的配方跳过）", maxOutRarity),
      el("h3", { text: "天赋 / 生活技能预设" }),
      field("天赋单职业最多点数 (1–70)", maxPoints, "四职业独立 talent_plan：JSON 对象，值为目标 key 列表（重复次数为目标点数）"),
      field("talent_plan（JSON）", talentJson, "例如 {\"hero_1\":[\"keyA\",\"keyA\",\"keyB\"]} 或 default"),
      field("生活技能保留金币 reserve_gold", lifeReserve),
      field("生活技能优先目标 key（逗号分隔）", lifePlan),
      el("h3", { text: "拍卖允许七类（默认空）与强制保留" }),
      catBox,
      field("强制保留标识（基础资源键/商品 ID，逗号分隔，优先于类别）", forceKeep),
      field("Steam 定价方式", pricingSelect),
      field("商人回城触发比例 %", retRatio),
      field("商人碎片保留比例 %", resRatio),
      field("商人部位配额（JSON 映射）", slotCounts),
      saveBtn,
    );
  }

  function renderCubeGrowth() {
    const runCube = (kind, label) =>
      button(
        `执行一次${label}合成`,
        (e) =>
          ctx.run(e.currentTarget, async () => {
            const ok = await confirmDialog({
              title: `确认执行一次${label}合成`,
              body: [M14_RISK_TEXT, "按实时配方 count（1–10 槽）执行，包括 3 合 1 同名神圣配方；不足 count 件不部分提交；锁定/穿戴/保留/强化/孔位保护默认生效。"],
              confirmText: "备份并执行一次",
              danger: true,
            });
            if (!ok) return;
            lastOpResult = await api.post("/m14/cube/run", { kind, max_batches: 1, confirm_risk: true });
            // 批次含锁定物品：逐件解锁（每件独立备份/回执）后重跑一次合成。
            const first = lastOpResult?.batches?.[0];
            if (first?.status === "needs_unlock" && Array.isArray(first.unlock_items) && first.unlock_items.length > 0) {
              const okUnlock = await confirmDialog({
                title: `批次含 ${first.unlock_items.length} 个已锁定格子`,
                body: [
                  "已开启“允许解锁并消耗锁定物品”。本轮尚未合成、尚未解锁。",
                  "将逐件解锁（每件独立备份与回执），全部成功后再重跑一次合成。",
                ],
                confirmText: "逐件解锁并继续合成",
                danger: true,
              });
              if (!okUnlock) {
                await refreshAll();
                return;
              }
              for (const item of first.unlock_items) {
                const rec = await submit(api, "/inventory/unlock", { mode: "apply", items: [item] });
                if (rec.outcome !== "ok") {
                  toast(`解锁未成功：${receiptTitle(rec)}`, "error");
                  await refreshAll();
                  return;
                }
              }
              lastOpResult = await api.post("/m14/cube/run", { kind, max_batches: 1, confirm_risk: true });
            }
            toast(`合成执行返回：${lastOpResult.status}`, "ok");
            await refreshAll();
          }),
        { kind: "primary" },
      );

    const runGrowth = (scope, label) =>
      button(
        `执行一次${label}预设`,
        (e) =>
          ctx.run(e.currentTarget, async () => {
            const ok = await confirmDialog({
              title: `确认执行${label}预设`,
              body: [
                M14_RISK_TEXT,
                scope === "talent" ? "天赋只加不减：已投入点数不会被洗掉，点数不足即停止。" : "每步学习前重新核对金币保留预算并完整备份。",
              ],
              confirmText: "备份并执行",
              danger: true,
            });
            if (!ok) return;
            lastOpResult = await api.post("/m14/growth/run", { scope, confirm_risk: true });
            toast(`${label}返回：${lastOpResult.status}`, "ok");
            await refreshAll();
          }),
      );

    const clearPending = button(
      "核对并清除陈旧合成 pending 标记",
      (e) =>
        ctx.run(e.currentTarget, async () => {
          const ok = await confirmDialog({
            title: "清除陈旧合成在途标记",
            body: ["仅在当前只读快照确认本批原材料全部仍在背包时才会清除；若已有材料消失会被拒绝。"],
            confirmText: "核对并清除",
          });
          if (!ok) return;
          lastOpResult = await api.post("/m14/pending/clear", { kind: "cube", confirm_risk: true });
          toast(`清除结果：${lastOpResult.cleared ? "已清除" : "无待清除标记"}`, "ok");
          await refreshAll();
        }),
    );

    replace(
      cubeGrowthCard,
      el("h2", { text: "合成与成长预设执行" }),
      el("p", { class: "hint", text: "执行前提：对应类别开关已开启、主城、无传送读条、鼠标左键未按下、托管已暂停。每次写入前先完整备份存档。" }),
      el("div", { class: "button-row" }, runCube("gem", "宝石"), runCube("rune", "符文"), runCube("equip", "装备")),
      el("div", { class: "button-row" }, runGrowth("talent", "天赋"), runGrowth("life_skill", "生活技能")),
      el("div", { class: "button-row" }, clearPending),
    );
  }

  function renderMerchant() {
    const shards = el("input", { type: "number", value: "0", attrs: { min: "0" } });
    const tier = el("input", { type: "number", value: "0", attrs: { min: "0", max: "4" } });
    const unlockedCb = el("input", { type: "checkbox" });
    const manualCb = el("input", { type: "checkbox" });
    const summaryBox = el("div", { class: "hint", attrs: { "aria-live": "polite" }, text: merchantPlanSummary(null) });
    let lastPlan = null;

    const planBtn = button(
      "查询神秘商人只读规划",
      (e) =>
        ctx.run(e.currentTarget, async () => {
          lastPlan = await api.post("/m14/merchant/plan", {
            shards: parseIntClamped(shards.value, 0, Number.MAX_SAFE_INTEGER, 0),
            relic_tier: parseIntClamped(tier.value, 0, 4, 0),
            unlocked: unlockedCb.checked,
            manual_trigger: manualCb.checked,
          });
          replace(
            summaryBox,
            el("p", { text: merchantPlanSummary(lastPlan) }),
            el(
              "pre",
              { text: JSON.stringify(lastPlan.batches || [], null, 2) },
            ),
          );
        }),
    );

    replace(
      merchantCard,
      el("h2", { text: "神秘商人（只读规划 plan_only）" }),
      el("p", { class: "hint", text: "原生购买唯一性尚未完成验证，M14a 不代解锁、不自动购买。解锁条件（原生）：20 级 / 2000 金 / 3 恶魔头骨。" }),
      el("div", { class: "form-grid" },
        field("当前灵魂碎片 shards", shards),
        field("圣匣容量等级 relic_tier (0–4)", tier)),
      field("已原生解锁", unlockedCb),
      field("已在商人窗口（手动触发比例豁免）", manualCb),
      planBtn,
      summaryBox,
    );
    void lastPlan;
  }

  function renderAutoAuction() {
    const st = auctionStatus || {};
    const candList = el("div", {});
    const cands = Array.isArray(st.candidates) ? st.candidates : [];
    const selectedOptions = new Set(
      AUCTION_CATEGORY_OPTIONS.map((o) => o.value).filter((v) => (st.auction_allowed_categories || []).includes(v)),
    );
    void selectedOptions;

    for (const c of cands) {
      candList.append(
        el(
          "label",
          { class: "hint" },
          `${c.slot_index}: ${c.uid || "(无 uid)"} · ${c.category || "非七类"} · ${c.eligible ? "符合自动名单" : `跳过(${c.skipped_reason || "原因未列"})`}`,
        ),
      );
    }

    const refreshBtn = button(
      "刷新拍卖与候选状态",
      (e) => ctx.run(e.currentTarget, () => refreshAll()),
    );

    const runAutoBtn = button(
      "执行一轮拍卖上传",
      (e) =>
        ctx.run(e.currentTarget, async () => {
          const ok = await confirmDialog({
            title: "执行一轮游戏拍卖上传",
            body: [
              M14_RISK_TEXT,
              "只上传七类已勾选允许类别中的物品；强制保留名单优先；若三层日志存在未闭环记录则先只读核验且不叠加新上传。",
            ],
            confirmText: "备份并执行一轮",
            danger: true,
          });
          if (!ok) return;
          lastOpResult = await api.post("/m14/auction/run", { confirm_risk: true, max_items: 1 });
          toast(`拍卖上传轮次完成：${lastOpResult.status}`, "ok");
          await refreshAll();
        }),
      { kind: "primary" },
    );

    const counts = st.open_counts || {};
    replace(
      autoAuctionCard,
      el("h2", { text: "拍卖行自动上传与三层日志状态" }),
      st.frozen ? el("p", { class: "banner error", text: `已冻结：${st.frozen_reason || "日志损坏"}` }) : null,
      el("p", {
        class: "hint",
        text: `未闭环上传 ${counts.upload_pending ?? 0} · 待认领 Steam 衔接 ${counts.awaiting_steam_intents ?? 0} · 活跃 Steam 卖单 ${counts.active_steam_orders ?? 0}（累计 ${counts.total_orders ?? 0}）`,
      }),
      el("div", { class: "button-row" }, refreshBtn, runAutoBtn),
      el("h3", { text: "当前背包物品自动预筛（仅供自动名单参考）" }),
      cands.length > 0 ? candList : el("p", { class: "hint", text: "背包为空或未连接读取状态。" }),
    );
  }

  function renderManualAuction() {
    const st = auctionStatus || {};
    const cands = Array.isArray(st.candidates) ? st.candidates : [];
    const selBox = el("div", {});

    for (const c of cands) {
      const cb = el("input", { type: "checkbox" });
      cb.checked = selectedBagSlots.has(c.slot_index);
      cb.addEventListener("change", () => {
        if (cb.checked) selectedBagSlots.add(c.slot_index);
        else selectedBagSlots.delete(c.slot_index);
      });
      selBox.append(
        el(
          "label",
          { class: "hint" },
          cb,
          ` 背包格 ${c.slot_index} · ${c.base_item_key || c.uid}（uid=${c.uid || "无"}）`,
        ),
      );
    }

    const storageInput = el("input", {
      type: "text",
      value: storageExtraText,
      placeholder: "如 0, 3（仓库格号）",
    });
    storageInput.addEventListener("input", () => {
      storageExtraText = storageInput.value;
    });
    const autoRetrieveCb = el("input", { type: "checkbox" });
    autoRetrieveCb.checked = true;
    autoRetrieveCb.addEventListener("change", () => {
      renderPreviewDetail();
    });
    const steamCb = el("input", { type: "checkbox" });
    steamCb.checked = alsoSteamManual;
    steamCb.addEventListener("change", () => {
      alsoSteamManual = steamCb.checked;
    });

    const previewBox = el("div", { attrs: { "aria-live": "polite" } });

    const renderPreviewDetail = () => {
      if (!lastPreview) {
        replace(previewBox, el("p", { class: "hint", text: "尚未生成预览" }));
        return;
      }
      const counts = manualPreviewCounts(lastPreview);
      const check = canSubmitManualPreview(lastPreview, Date.now());
      replace(
        previewBox,
        el("p", {
          text: `预览 ${lastPreview.preview_id} · 共 ${counts.total} 项（可提交 ${counts.eligible}、仓库需先取回 ${counts.storage_need_retrieve}、其它跳过 ${counts.blocked}）· 到期时间 ${new Date(lastPreview.expires_at_ms).toLocaleTimeString()}`,
        }),
        el("p", { class: "hint", text: check.ok ? "当前预览可提交（提交时会逐件复核身份与主城状态）。" : check.reason }),
        el("pre", {
          text: JSON.stringify(
            lastPreview.items.map((it) => ({
              slot: it.slot_index,
              container: it.container,
              uid: it.uid,
              eligible: it.eligible,
              reason: it.reason,
              estimated_seller_price: it.estimated_seller_price,
            })),
            null,
            2,
          ),
        }),
      );
    };

    const previewBtn = button(
      "生成上架预览（60 秒有效）",
      (e) =>
        ctx.run(e.currentTarget, async () => {
          const selections = Array.from(selectedBagSlots).map((index) => ({ container: "inventory", index }));
          for (const tok of parseKeyList(storageExtraText)) {
            const n = Number.parseInt(tok, 10);
            if (Number.isInteger(n) && n >= 0) selections.push({ container: "storage", index: n });
          }
          const payload = manualSelectionPayload(selections, alsoSteamManual, autoRetrieveCb.checked);
          lastPreview = await api.post("/m14/manual-auction/preview", payload);
          toast("预览已生成（不依赖自动名单；also_sell_steam 已严格核验）", "ok");
          renderPreviewDetail();
        }),
    );

    const submitBtn = button(
      "提交上架",
      (e) =>
        ctx.run(e.currentTarget, async () => {
          const check = canSubmitManualPreview(lastPreview, Date.now());
          if (!check.ok) {
            toast(check.reason, "warn");
            return;
          }
          const ok = await confirmDialog({
            title: "确认上架交易所",
            body: [
              M14_RISK_TEXT,
              lastPreview.auto_retrieve_storage
                ? "勾选了自动取回仓库物品：提交时先经搬运链路取回背包（含备份与回执），再逐件上传。"
                : null,
              lastPreview.also_sell_steam
                ? "已勾选同时挂 Steam：逐件走三层防重日志并按定价上架，核验失效将立即终止后续联动。"
                : "仅上架游戏拍卖行，不触碰 Steam 市场。",
            ],
            confirmText: "备份并提交",
            danger: true,
          });
          if (!ok) return;
          const res = await api.post("/m14/manual-auction/submit", {
            preview_id: lastPreview.preview_id,
            confirm_risk: true,
          });
          toast(`手动上架处理完成：${res.status}`, "ok");
          lastPreview = null;
          renderPreviewDetail();
          await refreshAll();
        }),
      { kind: "primary" },
    );

    const cancelBtn = button(
      "取消后续未提交批次",
      (e) =>
        ctx.run(e.currentTarget, async () => {
          if (!lastPreview) {
            toast("没有可取消的预览", "warn");
            return;
          }
          const res = await api.post("/m14/manual-auction/cancel", { preview_id: lastPreview.preview_id });
          toast(res.note || "已取消后续未提交批次", "ok");
          lastPreview.cancelled = true;
          renderPreviewDetail();
        }),
    );

    renderPreviewDetail();
    replace(
      manualAuctionCard,
      el("h2", { text: "手动多选上架交易所（与自动名单解耦）" }),
      el("p", { class: "hint", text: "支持背包多选直接上架；仍排除穿戴/绑定/强化/孔位与原生不可交易物品，不改锁定。勾选自动取回后，仓库物品会在提交时先经搬运链路取回背包再上传（含备份与回执）。" }),
      selBox,
      field("附加仓库格下标", storageInput),
      el("label", { class: "check" }, autoRetrieveCb, el("span", { text: "自动取回仓库物品后再上架（默认开启；未勾选时仅提示先手动取回）" })),
      field("可选同时挂 Steam（also_sell_steam，核验失效不静默降级）", steamCb),
      el("div", { class: "button-row" }, previewBtn, submitBtn, cancelBtn),
      previewBox,
    );
  }

  function renderAll() {
    renderBanner();
    renderSettingsCard();
    renderCubeGrowth();
    renderMerchant();
    renderAutoAuction();
    renderManualAuction();
  }

  renderAll();

  return {
    show() {
      refreshAll().catch((err) => ctx.reportError(err));
      m16Sections.refresh().catch((err) => ctx.reportError(err));
    },
    hide() {},
  };
}
