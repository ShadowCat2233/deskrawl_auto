// 宝石 10 合 1 制作、战斗技能预设、神秘商人自动购买卡片视图（开箱即用、零黑话、一键直达）。

import { ensureQuickConsent } from "./consent.js";
import { button, confirmDialog, el, field, replace, select, toast } from "./dom.js";
import {
  gemRecipeOptions,
  merchantBuyCapability,
  parseIntClamped,
  presetDraftFromConfig,
  presetSelectOptions,
  removePreset,
  upsertPreset,
  validatePresetDraft,
} from "./m16-logic.js";

export function createM16Sections(ctx, root, { mount = true } = {}) {
  const { api } = ctx;
  let craftState = null;
  let craftError = "";
  let skillState = null;
  let skillError = "";
  let selectedOutput = "";
  let craftTimes = 1;
  let craftReserve = 0;
  let selectedPreset = "";
  let presetDraft = presetDraftFromConfig(null);
  let originalPresetName = null;
  let running = false;
  let lastResult = null;
  let merchantState = null;
  let merchantError = "";
  let merchantCurrencyText = "";
  let merchantReserve = 0;
  let merchantMaxCount = 3;
  let merchantMaxPrice = 100000;

  const craftCard = el("section", { class: "card", attrs: { "aria-label": "宝石 10 合 1 制作" } });
  const skillCard = el("section", { class: "card", attrs: { "aria-label": "战斗技能预设" } });
  const merchantCard = el("section", { class: "card", attrs: { "aria-label": "神秘商人自动购买" } });
  const resultHost = el("div", { class: "m16-result-host" });
  const m16Banner = el("p", {
    class: "muted small",
    text: "制作与技能在门禁允许时可执行；神秘商人购买仅本地角色。每次写入前均会自动完整备份本地存档。",
  });

  if (mount && root) {
    replace(
      root,
      m16Banner,
      el("div", { class: "two-col-grid" }, craftCard, skillCard),
      merchantCard,
      resultHost,
    );
  }

  async function refreshCraft() {
    craftError = "";
    renderCraft();
    try {
      const q = selectedOutput ? `?output_asset=${encodeURIComponent(selectedOutput)}` : "";
      craftState = await api.get(`/m16/craft/recipes${q}`);
      if (!selectedOutput && craftState.target_output) selectedOutput = craftState.target_output;
    } catch (err) {
      craftError = err?.info?.message || String(err?.message || err);
    }
    renderCraft();
  }

  async function refreshSkills() {
    skillError = "";
    renderSkill();
    try {
      skillState = await api.get("/m16/skills");
    } catch (err) {
      skillError = err?.info?.message || String(err?.message || err);
    }
    renderSkill();
  }

  async function refreshMerchant() {
    merchantError = "";
    renderMerchant();
    try {
      const q = merchantCurrencyText.trim()
        ? `?currency_asset=${encodeURIComponent(merchantCurrencyText.trim())}`
        : "";
      merchantState = await api.get(`/m16/merchant/overview${q}`);
    } catch (err) {
      merchantError = err?.info?.message || String(err?.message || err);
    }
    renderMerchant();
  }

  async function refreshAll() {
    await Promise.allSettled([refreshCraft(), refreshSkills(), refreshMerchant()]);
  }

  function showResult(title, v) {
    lastResult = { title, value: v };
    const statusText = v?.status || (v?.ok === true ? "完成" : "已返回");
    replace(
      resultHost,
      el(
        "section",
        { class: "card" },
        el("p", { class: "small", text: `${title}：${statusText}` }),
        el(
          "details",
          { class: "advanced-fold" },
          el("summary", { text: "查看详细数据" }),
          el("pre", { class: "mono-block", text: JSON.stringify(v, null, 2) }),
        ),
      ),
    );
  }

  async function patchM16Settings(patch, riskConfirmed) {
    const body = { settings: patch };
    if (riskConfirmed) body.confirm_risk = true;
    return api.post("/m16/skills/presets", body);
  }

  function renderCraft() {
    if (!ctx.connected()) {
      replace(craftCard, el("h2", { text: "宝石 10 合 1 制作" }), el("p", { class: "muted", text: "连接游戏后自动读取可用宝石配方。" }));
      return;
    }
    if (!craftState) {
      replace(
        craftCard,
        el("div", { class: "dash-card-head" }, el("h2", { text: "宝石 10 合 1 制作" }), button("重试读取", () => refreshCraft(), { iconName: "refresh", kind: "ghost" })),
        craftError
          ? el("p", { class: "banner banner-warn small", text: `读取宝石配方失败：${craftError}` })
          : el("p", { class: "muted", text: "正在读取宝石配方…" }),
      );
      return;
    }
    const opts = gemRecipeOptions(craftState.gem_10in1_recipes);
    if (!selectedOutput && opts.length > 0) selectedOutput = opts[0].value;
    const outSel = select(
      opts.length ? opts : [{ value: "", label: "暂无可用配方" }],
      selectedOutput,
      (val) => {
        selectedOutput = val;
        refreshCraft().catch((err) => ctx.reportError(err));
      },
    );

    const timesInput = el("input", {
      type: "number",
      min: 1,
      max: 10,
      value: craftTimes,
      on: {
        input: (e) => {
          craftTimes = parseIntClamped(e.currentTarget.value, 1, 1, 10);
        },
      },
    });
    const reserveInput = el("input", {
      type: "number",
      min: 0,
      value: craftReserve,
      on: {
        input: (e) => {
          craftReserve = Math.max(0, Number(e.currentTarget.value) || 0);
        },
      },
    });

    const plan = craftState.plan;
    const executable = Boolean(selectedOutput && !craftState.pending && (!plan || plan.executable !== false));
    const planText = plan
      ? plan.executable
        ? `可制作：最多 ${plan.times} 次（当前材料 ${plan.material_before} 个 · 金币 ${plan.gold_before}）`
        : `暂时无法制作：${plan.reason || "材料或金币不足"}（材料 ${plan.material_before} · 金币 ${plan.gold_before}）`
      : "选择目标宝石后自动计算可制作次数";

    const children = [
      el(
        "div",
        { class: "dash-card-head" },
        el("h2", { text: "宝石 10 合 1 制作" }),
        button("刷新", () => refreshCraft().catch((err) => ctx.reportError(err)), { iconName: "refresh", kind: "ghost" }),
      ),
      el("p", { class: "muted small", text: "选择目标宝石与次数直接点击制作；自动备份存档，材料或金币不足时自动停止。" }),
      field("目标宝石", outSel),
      el("div", { class: "dash-inline-fields" }, field("制作次数（1–10）", timesInput), field("保留金币下限", reserveInput)),
      el("p", { class: plan?.executable === false ? "banner banner-warn small" : "small", text: `当前金币：${craftState.gold ?? "—"} · ${planText}` }),
    ];

    if (craftState.pending) {
      const p = craftState.pending;
      children.push(
        el("div", { class: "banner banner-error small", text: `上次制作结果未确认（${p.output_asset}），请先在游戏背包里看一眼是否成功。` }),
        button(
          "已核对背包，解除锁定",
          (e) => {
            ctx.run(e.currentTarget, async () => {
              const ok = await confirmDialog({
                title: "解除制作保护锁",
                body: ["请确认已在游戏背包中核对上次材料与产物，解除后不会重发上次请求。"],
                confirmText: "确认解除",
                danger: true,
              });
              if (!ok) return;
              const res = await api.post("/m16/craft/pending/clear", { confirm_risk: true, intent_id: p.intent_id });
              showResult("解除制作锁", res);
              await refreshCraft();
            });
          },
          { kind: "danger" },
        ),
      );
    }

    children.push(
      el(
        "div",
        { class: "form-actions" },
        button(
          running ? "正在制作…" : "立即制作宝石",
          (e) => {
            ctx.run(e.currentTarget, async () => {
              if (!selectedOutput) {
                toast("请先选择目标宝石。", "warn");
                return;
              }
              const ok = await ensureQuickConsent({
                actionName: `宝石 10 合 1 制作「${selectedOutput}」×${craftTimes}`,
                details: ["会消耗对应材料与金币，执行前自动备份本地存档。"],
              });
              if (!ok) return;
              running = true;
              renderCraft();
              try {
                if (!craftState.enabled) {
                  await patchM16Settings({ gem_recipe_enabled: true }, true);
                }
                const res = await api.post("/m16/craft/run", {
                  output_asset: selectedOutput,
                  times: craftTimes,
                  reserve_gold: craftReserve,
                  confirm_risk: true,
                });
                toast("宝石制作执行完成！", "ok");
                showResult("宝石 10 合 1 制作", res);
                await refreshCraft();
              } finally {
                running = false;
                renderCraft();
              }
            });
          },
          { kind: "primary", disabled: running || !executable },
        ),
      ),
    );
    replace(craftCard, ...children);
  }

  function renderSkill() {
    if (!ctx.connected()) {
      replace(skillCard, el("h2", { text: "战斗技能预设" }), el("p", { class: "muted", text: "连接游戏后读取角色技能与当前 4 个技能槽。" }));
      return;
    }
    if (!skillState) {
      replace(
        skillCard,
        el("div", { class: "dash-card-head" }, el("h2", { text: "战斗技能预设" }), button("重试读取", () => refreshSkills(), { iconName: "refresh", kind: "ghost" })),
        skillError
          ? el("p", { class: "banner banner-warn small", text: `读取技能状态失败：${skillError}` })
          : el("p", { class: "muted", text: "正在读取技能信息…" }),
      );
      return;
    }
    const settings = skillState.settings || {};
    const presets = settings.skill_presets || [];
    const abilities = skillState.abilities || [];
    const curSlots = skillState.current_slots || ["", "", "", ""];

    const abilityOpts = [{ value: "", label: "（保持当前不变）" }].concat(
      abilities.map((a) => ({
        value: a.key,
        label: `${a.key}（Lv${a.level_req} · ${a.learned ? "已学" : "未学"}）`,
      })),
    );

    const presetSel = select(presetSelectOptions(presets), selectedPreset, (val) => {
      selectedPreset = val;
      renderSkill();
    });

    const autoSwitchCb = el("input", {
      type: "checkbox",
      checked: Boolean(settings.skill_auto_preset_enabled && settings.confirm_auto),
      on: {
        change: (e) => {
          const next = e.currentTarget.checked;
          ctx.run(e.currentTarget, async () => {
            if (next) {
              const ok = await ensureQuickConsent({
                actionName: "开启按角色等级自动切换战斗技能",
                details: ["角色升级解锁更高档预设时自动换技能，切换前自动备份存档。"],
              });
              if (!ok) {
                renderSkill();
                return;
              }
            }
            await patchM16Settings(
              next
                ? { skill_preset_enabled: true, skill_auto_preset_enabled: true, confirm_auto: true }
                : { skill_auto_preset_enabled: false, confirm_auto: false },
              next,
            );
            toast(next ? "已开启按等级自动切换技能。" : "已关闭自动切换技能。", "ok");
            await refreshSkills();
          });
        },
      },
    });

    const nameInput = el("input", { type: "text", value: presetDraft.name, placeholder: "例如：15 级刷图套" });
    const minLvInput = el("input", { type: "number", min: 1, max: 200, value: presetDraft.min_player_level });
    const slotSelects = [0, 1, 2, 3].map((i) => select(abilityOpts, presetDraft.slots[i] || ""));

    const presetListEl =
      presets.length === 0
        ? el("p", { class: "muted small", text: "还没有技能预设，在下方新建一套即可随时一键切换。" })
        : el(
            "div",
            { class: "table-wrap" },
            el(
              "table",
              { class: "table" },
              el("thead", {}, el("tr", {}, el("th", { text: "预设名称" }), el("th", { text: "解锁等级" }), el("th", { text: "技能配置" }), el("th", { text: "操作" }))),
              el(
                "tbody",
                {},
                ...presets.map((p) =>
                  el(
                    "tr",
                    {},
                    el("td", { text: p.name }),
                    el("td", { text: `Lv ${p.min_player_level}` }),
                    el("td", { text: p.slots.map((s, i) => `${i + 1}:${s || "—"}`).join("  ") }),
                    el(
                      "td",
                      {},
                      el(
                        "div",
                        { class: "button-row" },
                        button("应用", (e) => applySkillPreset(e.currentTarget, p.name), { kind: "primary", disabled: running }),
                        button("编辑", () => {
                          presetDraft = presetDraftFromConfig(p);
                          originalPresetName = p.name;
                          renderSkill();
                        }),
                        button(
                          "删除",
                          (e) => {
                            ctx.run(e.currentTarget, async () => {
                              await patchM16Settings({ skill_presets: removePreset(presets, p.name) }, false);
                              if (originalPresetName === p.name) {
                                presetDraft = presetDraftFromConfig(null);
                                originalPresetName = null;
                              }
                              toast(`已删除预设「${p.name}」。`, "ok");
                              await refreshSkills();
                            });
                          },
                          { kind: "danger-ghost" },
                        ),
                      ),
                    ),
                  ),
                ),
              ),
            ),
          );

    async function applySkillPreset(btnNode, targetName) {
      const ok = await ensureQuickConsent({
        actionName: targetName ? `切换到技能预设「${targetName}」` : "按当前等级自动应用最高技能预设",
        details: ["将修改当前 4 个战斗技能槽，修改前自动备份存档。"],
      });
      if (!ok) return;
      await ctx.run(btnNode, async () => {
        running = true;
        renderSkill();
        try {
          if (!settings.skill_preset_enabled) {
            await patchM16Settings({ skill_preset_enabled: true }, true);
          }
          const body = { confirm_risk: true };
          if (targetName) body.preset_name = targetName;
          const res = await api.post("/m16/skills/apply", body);
          toast("战斗技能预设已应用！", "ok");
          showResult("战斗技能切换", res);
          await refreshSkills();
        } finally {
          running = false;
          renderSkill();
        }
      });
    }

    replace(
      skillCard,
      el(
        "div",
        { class: "dash-card-head" },
        el("h2", { text: "战斗技能预设" }),
        button("刷新", () => refreshSkills().catch((err) => ctx.reportError(err)), { iconName: "refresh", kind: "ghost" }),
      ),
      el("p", {
        class: "muted small",
        text: `当前等级 Lv ${skillState.player_level ?? "?"} · 当前技能槽：${curSlots.map((s, i) => `槽${i + 1}=${s || "空"}`).join("  ")}`,
      }),
      el("label", { class: "check" }, autoSwitchCb, el("span", { text: "角色升级时按预设自动切换技能" })),
      presetListEl,
      presets.length > 0
        ? el(
            "div",
            { class: "toolbar" },
            field("快速应用", presetSel),
            button("一键应用选中预设", (e) => applySkillPreset(e.currentTarget, selectedPreset), {
              kind: "primary",
              disabled: running || !skillState.book_ready,
            }),
          )
        : null,
      el(
        "details",
        { class: "advanced-fold", open: presets.length === 0 || Boolean(originalPresetName) },
        el("summary", { text: originalPresetName ? `编辑预设：${originalPresetName}` : "新建技能预设" }),
        el("div", { class: "dash-inline-fields" }, field("预设名称", nameInput), field("最低生效等级", minLvInput)),
        el("div", { class: "dash-inline-fields" }, ...slotSelects.map((sel, i) => field(`技能槽 ${i + 1}`, sel))),
        el(
          "div",
          { class: "button-row" },
          button(
            originalPresetName ? "保存预设修改" : "保存为新预设",
            (e) => {
              const draft = {
                name: nameInput.value,
                min_player_level: parseIntClamped(minLvInput.value, 1, 1, 200),
                slots: slotSelects.map((s) => s.value),
              };
              const check = validatePresetDraft(draft, presets, originalPresetName);
              if (!check.ok) {
                toast(check.errors.join("；"), "warn");
                return;
              }
              const nextList = upsertPreset(presets, draft, originalPresetName);
              ctx.run(e.currentTarget, async () => {
                await patchM16Settings({ skill_presets: nextList }, false);
                presetDraft = presetDraftFromConfig(null);
                originalPresetName = null;
                toast("技能预设已保存！", "ok");
                await refreshSkills();
              });
            },
            { kind: "primary" },
          ),
          originalPresetName
            ? button("取消编辑", () => {
                presetDraft = presetDraftFromConfig(null);
                originalPresetName = null;
                renderSkill();
              })
            : null,
        ),
      ),
    );
  }

  function renderMerchant() {
    if (!ctx.connected()) {
      replace(merchantCard, el("h2", { text: "神秘商人自动购买" }), el("p", { class: "muted", text: "连接游戏后可读取商人报价。真实购买仅本地角色可用。" }));
      return;
    }
    const capability = merchantBuyCapability({
      connected: true,
      online: ctx.store?.state?.writes?.online === true,
    });
    const s = merchantState || { enabled: false, quotes: [], pending: null, budget: null };
    const currencyInput = el("input", {
      type: "text",
      value: merchantCurrencyText,
      placeholder: "留空 = 花金币；填材料名 = 花对应碎片/材料",
      on: { input: (e) => { merchantCurrencyText = e.currentTarget.value; } },
    });
    const reserveInput = el("input", {
      type: "number",
      min: 0,
      value: merchantReserve,
      on: { input: (e) => { merchantReserve = Math.max(0, Number(e.currentTarget.value) || 0); } },
    });
    const countInput = el("input", {
      type: "number",
      min: 1,
      max: 20,
      value: merchantMaxCount,
      on: { input: (e) => { merchantMaxCount = parseIntClamped(e.currentTarget.value, 1, 1, 20); } },
    });
    const maxPriceInput = el("input", {
      type: "number",
      min: 1,
      max: 10000000,
      value: merchantMaxPrice,
      on: { input: (e) => { merchantMaxPrice = Math.max(1, Number(e.currentTarget.value) || 1); } },
    });

    const quoteRows = (s.quotes || []).slice(0, 40).map((q) =>
      el("tr", {}, el("td", { text: q.base_item_id }), el("td", { text: q.slot || "—" }), el("td", { text: String(q.price) })),
    );
    const hasAffordable = (s.quotes || []).some((q) => Number(q.price) > 0 && Number(q.price) <= merchantMaxPrice);

    const children = [
      el(
        "div",
        { class: "dash-card-head" },
        el("h2", { text: "神秘商人自动购买" }),
        button("刷新报价与预算", (e) => ctx.run(e.currentTarget, refreshMerchant), { iconName: "refresh", kind: "ghost" }),
      ),
      el("p", { class: capability.canBuy ? "muted small" : "banner banner-warn small", text: `${capability.reason} 逐件备份并核对货币类型，绝不花错金币。` }),
      el(
        "div",
        { class: "dash-inline-fields" },
        field("使用货币（留空=金币）", currencyInput),
        field("保留余额下限", reserveInput),
        field("最多购买件数", countInput),
        field("单价上限", maxPriceInput),
      ),
      el("p", {
        class: merchantError ? "banner banner-warn small" : "small",
        text: merchantError ? `读取报价提示：${merchantError}` : `当前可用货币余额：${s.budget ?? "—"} · 当前可买报价 ${quoteRows.length} 项`,
      }),
    ];

    if (s.pending) {
      const p = s.pending;
      children.push(
        el("div", { class: "banner banner-error small", text: `上次购买结果未确认（${p.base_item_id}），请先在游戏内检查背包与货币。` }),
        button(
          "已核对，解除购买锁",
          (e) => {
            ctx.run(e.currentTarget, async () => {
              const ok = await confirmDialog({
                title: "解除购买保护锁",
                body: ["请确认已在游戏内核对上次购买结果，解除后不会重发。"],
                confirmText: "确认解除",
                danger: true,
              });
              if (!ok) return;
              await api.post("/m16/merchant/pending/clear", { confirm_risk: true, intent_id: p.intent_id });
              await refreshMerchant();
            });
          },
          { kind: "danger" },
        ),
      );
    }

    children.push(
      quoteRows.length
        ? el(
            "div",
            { class: "table-wrap" },
            el(
              "table",
              { class: "table" },
              el("thead", {}, el("tr", {}, el("th", { text: "商品" }), el("th", { text: "部位" }), el("th", { text: "价格" }))),
              el("tbody", {}, ...quoteRows),
            ),
          )
        : el("p", { class: "muted small", text: "暂未读取到报价，请打开游戏内神秘商人界面后点右上角「刷新报价」。" }),
      el(
        "div",
        { class: "form-actions" },
        button(
          running ? "正在购买…" : "一键自动购买",
          (e) => {
            ctx.run(e.currentTarget, async () => {
              const ok = await ensureQuickConsent({
                actionName: `神秘商人自动购买（最多 ${merchantMaxCount} 件）`,
                details: [`币种：${merchantCurrencyText.trim() || "金币"}，单价上限 ${merchantMaxPrice}，逐件自动备份。`],
              });
              if (!ok) return;
              running = true;
              renderMerchant();
              try {
                if (!s.enabled) {
                  await patchM16Settings({ merchant_buy_enabled: true }, true);
                }
                const res = await api.post("/m16/merchant/run", {
                  currency_asset: merchantCurrencyText.trim() || null,
                  reserve_amount: merchantReserve,
                  max_count: merchantMaxCount,
                  max_unit_price: merchantMaxPrice,
                  confirm_risk: true,
                });
                toast("神秘商人购买执行完成！", "ok");
                showResult("神秘商人购买", res);
                await refreshMerchant();
              } finally {
                running = false;
                renderMerchant();
              }
            });
          },
          { kind: "primary", disabled: running || Boolean(s.pending) || !hasAffordable || !capability.canBuy },
        ),
      ),
    );
    replace(merchantCard, ...children);
  }

  let lastConnectedPid = null;
  ctx.onChange((change) => {
    if (change === "state") {
      if (ctx.connected()) {
        const pid = ctx.store?.state?.game?.pid ?? "connected";
        if (lastConnectedPid !== pid) {
          lastConnectedPid = pid;
          if (mount) refreshAll();
        }
      } else {
        lastConnectedPid = null;
        craftState = null;
        skillState = null;
        merchantState = null;
        renderCraft();
        renderSkill();
        renderMerchant();
      }
    }
  });

  renderCraft();
  renderSkill();
  renderMerchant();
  if (mount && ctx.connected()) {
    lastConnectedPid = ctx.store?.state?.game?.pid ?? "connected";
    refreshAll();
  }

  return {
    refreshCraft, refreshSkills, refreshMerchant,
    refresh() {
      return refreshAll();
    },
    get lastResult() {
      return lastResult;
    },
    sections: {
      banner: m16Banner,
      craftCard,
      skillCard,
      merchantCard,
      resultBox: resultHost,
    },
  };
}
