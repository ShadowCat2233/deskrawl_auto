// M16 卡片视图：宝石 10 合 1 制作与战斗技能预设（挂在“合成与拍卖”页底部）。
// 全部使用 dom.js 安全 DOM 构建函数（纯 textContent 文本节点，杜绝 HTML 字符串注入）；写操作均弹确认并传 confirm_risk: true。

import { button, confirmDialog, el, field, replace, select, toast } from "./dom.js";
import {
  M16_RISK_TEXT,
  M16_SWITCH_LABELS,
  gemCraftCanSubmit,
  gemRecipeOptions,
  merchantRunCanSubmit,
  parseIntClamped,
  presetDraftFromConfig,
  presetSelectOptions,
  removePreset,
  skillApplyCanSubmit,
  upsertPreset,
  validatePresetDraft,
} from "./m16-logic.js";

export function createM16Sections(ctx, root) {
  const { api } = ctx;
  let craftState = null;
  let skillState = null;
  let selectedOutput = "";
  let craftTimes = 1;
  let craftReserve = 0;
  let craftConfirm = false;
  let skillConfirm = false;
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
  let merchantConfirm = false;

  const craftCard = el("section", { class: "card", attrs: { "aria-label": "宝石 10 合 1 制作" } });
  const skillCard = el("section", { class: "card", attrs: { "aria-label": "战斗技能预设" } });
  const merchantCard = el("section", { class: "card", attrs: { "aria-label": "神秘商人自动购买" } });
  const resultBox = el("pre", { class: "mono-block", text: "" });

  replace(
    root,
    el("p", {
      class: "banner",
      text: `M16 原生扩展：${M16_RISK_TEXT}。默认仅允许本地（离线）角色写入。`,
    }),
    el("div", { class: "settings-layout" }, el("div", {}, craftCard), el("div", {}, skillCard)),
    merchantCard,
    resultBox,
  );

  async function refreshCraft() {
    const q = selectedOutput ? `?output_asset=${encodeURIComponent(selectedOutput)}` : "";
    craftState = await api.get(`/m16/craft/recipes${q}`);
    if (!selectedOutput && craftState.target_output) selectedOutput = craftState.target_output;
    renderCraft();
  }

  async function refreshSkills() {
    skillState = await api.get("/m16/skills");
    renderSkill();
  }

  async function refreshAll() {
    const results = await Promise.allSettled([refreshCraft(), refreshSkills(), refreshMerchant()]);
    for (const r of results) {
      if (r.status === "rejected") ctx.reportError(r.reason);
    }
  }

  function showResult(title, v) {
    lastResult = { title, value: v };
    resultBox.textContent = `${title}\n${JSON.stringify(v, null, 2)}`;
  }

  async function patchM16Settings(patch, riskConfirmed) {
    const body = { settings: patch };
    if (riskConfirmed) body.confirm_risk = true;
    const res = await api.post("/m16/skills/presets", body);
    toast("M16 设置已保存", "ok");
    return res;
  }

  async function toggleSwitch(key, label, nextChecked) {
    const turningOn = nextChecked && key !== "confirm_auto";
    if (turningOn) {
      const ok = await confirmDialog({
        title: `确认开启：${label}`,
        body: [M16_RISK_TEXT],
        confirmText: "确认开启",
        danger: true,
      });
      if (!ok) {
        renderCraft();
        renderSkill();
        return;
      }
    }
    const patch = { [key]: nextChecked };
    if (key === "skill_auto_preset_enabled" && nextChecked) {
      patch.skill_preset_enabled = true;
      patch.confirm_auto = true;
    }
    await patchM16Settings(patch, turningOn);
    await refreshAll();
  }

  function switchRow(key, currentVal) {
    const labelText = M16_SWITCH_LABELS[key] || key;
    const cb = el("input", {
      type: "checkbox",
      checked: currentVal === true,
      on: {
        change: (e) => {
          const checked = e.currentTarget.checked;
          ctx.run(e.currentTarget, () => toggleSwitch(key, labelText, checked)).catch((err) => ctx.reportError(err));
        },
      },
    });
    return el("label", { class: "check" }, cb, el("span", { text: labelText }));
  }

  function renderCraft() {
    if (!craftState) {
      replace(craftCard, el("h2", { text: "宝石 10 合 1 制作" }), el("p", { text: "加载中…" }));
      return;
    }
    const opts = gemRecipeOptions(craftState.gem_10in1_recipes);
    if (!selectedOutput && opts.length > 0) selectedOutput = opts[0].value;
    const outSel = select(opts, selectedOutput, (val) => {
      selectedOutput = val;
      refreshCraft().catch((err) => ctx.reportError(err));
    });
    const timesInput = el("input", {
      type: "number",
      min: 1,
      max: 10,
      value: craftTimes,
      on: {
        change: (e) => {
          craftTimes = parseIntClamped(e.currentTarget.value, 1, 1, 10);
        },
      },
    });
    const reserveInput = el("input", {
      type: "number",
      min: 0,
      value: craftReserve,
      on: {
        change: (e) => {
          craftReserve = Math.max(0, Number(e.currentTarget.value) || 0);
        },
      },
    });
    const confirmCb = el("input", {
      type: "checkbox",
      checked: craftConfirm,
      on: { change: (e) => { craftConfirm = e.currentTarget.checked; } },
    });

    const plan = craftState.plan;
    const planText = plan
      ? plan.executable
        ? `计划可执行：连续 ${plan.times} 次（每次 1 件，材料 ${plan.material_before} 个，金币 ${plan.gold_before}）`
        : `当前计划不可执行：${plan.reason || "未知原因"}（背包材料 ${plan.material_before}，金币 ${plan.gold_before}）`
      : "请选择目标宝石查看计划";

    const submitGate = gemCraftCanSubmit({
      overview: craftState,
      selectedOutput,
      times: craftTimes,
      confirmChecked: craftConfirm,
      running,
    });

    const children = [
      el("h2", { text: "宝石 10 合 1 制作" }),
      el("p", { class: "hint", text: "走游戏原生制作系统（非九槽合成器），仅离线本地角色可用；每次 1 件独立备份与外部数量核验，异常绝不重发。" }),
      switchRow("gem_recipe_enabled", craftState.enabled),
      field("目标产出宝石", outSel),
      el("div", { class: "toolbar" }, field("执行次数（1–10）", timesInput), field("保留金币 reserve_gold", reserveInput)),
      el("p", { text: `当前金币：${craftState.gold ?? "?"} · ${planText}` }),
      el("label", { class: "check" }, confirmCb, el("span", { text: "已阅读风险说明并确认本次宝石制作风险（confirm_risk）" })),
    ];

    if (craftState.pending) {
      const p = craftState.pending;
      children.push(
        el("div", { class: "banner error", text: `存在未闭环制作标记：${p.intent_id}（目标 ${p.output_asset}），新制作已冻结。请在游戏内人工核对背包后再清除。` }),
        button("人工核对已完成，清除 pending 标记", (e) => {
          ctx.run(e.currentTarget, async () => {
            const ok = await confirmDialog({
              title: "确认清除未闭环制作标记？",
              body: ["请确认已在游戏背包中人工核对本次材料与产出结果。清除后不会重发任何制作请求。"],
              danger: true,
            });
            if (!ok) return;
            const res = await api.post("/m16/craft/pending/clear", { confirm_risk: true, intent_id: p.intent_id });
            showResult("清除 pending 结果", res);
            await refreshCraft();
          }).catch((err) => ctx.reportError(err));
        }, { kind: "danger" }),
      );
    }

    children.push(
      button("执行宝石 10 合 1（逐件备份与核验）", (e) => {
        ctx.run(e.currentTarget, async () => {
          const gate = gemCraftCanSubmit({
            overview: craftState,
            selectedOutput,
            times: craftTimes,
            confirmChecked: craftConfirm,
            running,
          });
          if (!gate.ok) {
            toast(gate.reason, "warn");
            return;
          }
          const ok = await confirmDialog({
            title: "确认执行宝石 10 合 1？",
            body: [`目标：${selectedOutput}，计划最多执行 ${craftTimes} 次（按实际材料与预算截断）`, M16_RISK_TEXT],
            confirmText: "执行制作",
            danger: true,
          });
          if (!ok) return;
          running = true;
          try {
            const res = await api.post("/m16/craft/run", {
              output_asset: selectedOutput,
              times: craftTimes,
              reserve_gold: craftReserve,
              confirm_risk: true,
            });
            showResult("宝石制作执行结果", res);
            await refreshCraft();
          } finally {
            running = false;
          }
        }).catch((err) => ctx.reportError(err));
      }, { kind: "primary", disabled: !submitGate.ok, title: submitGate.reason }),
    );
    replace(craftCard, ...children);
  }

  function renderSkill() {
    if (!skillState) {
      replace(skillCard, el("h2", { text: "战斗技能预设" }), el("p", { text: "加载中…" }));
      return;
    }
    const settings = skillState.settings || {};
    const presets = settings.skill_presets || [];
    const abilities = skillState.abilities || [];
    const curSlots = skillState.current_slots || ["", "", "", ""];

    const abilityOpts = [{ value: "", label: "（保持不变）" }].concat(
      abilities.map((a) => ({
        value: a.key,
        label: `${a.key}（需 Lv${a.level_req}${a.learned ? "·已学" : "·未学"}）`,
      })),
    );

    const presetSel = select(presetSelectOptions(presets), selectedPreset, (val) => {
      selectedPreset = val;
      renderSkill();
    });
    const skillConfirmCb = el("input", {
      type: "checkbox",
      checked: skillConfirm,
      on: { change: (e) => { skillConfirm = e.currentTarget.checked; } },
    });

    // 预设编辑表单（用按钮触发读取各输入值，避免状态漂移）。
    const nameInput = el("input", { type: "text", value: presetDraft.name });
    const minLvInput = el("input", { type: "number", min: 1, max: 200, value: presetDraft.min_player_level });
    const slotSelects = [0, 1, 2, 3].map((i) => select(abilityOpts, presetDraft.slots[i] || ""));

    const presetListEl = el(
      "div",
      {},
      presets.length === 0
        ? el("p", { class: "hint", text: "尚未配置预设。建议为常用解锁档位各建一套（如 Lv1 / Lv5 / Lv15）。" })
        : el(
            "table",
            { class: "data-table" },
            el(
              "thead",
              el("tr", {}, el("th", { text: "名称" }), el("th", { text: "最低等级" }), el("th", { text: "槽位配置" }), el("th", { text: "操作" })),
            ),
            el(
              "tbody",
              ...presets.map((p) =>
                el(
                  "tr",
                  {},
                  el("td", { text: p.name }),
                  el("td", { text: `Lv${p.min_player_level}` }),
                  el("td", { text: p.slots.map((s, i) => `${i}:${s || "-"}`).join("  ") }),
                  el(
                    "td",
                    {},
                    button("编辑", () => {
                      presetDraft = presetDraftFromConfig(p);
                      originalPresetName = p.name;
                      renderSkill();
                    }),
                    " ",
                    button("删除", (e) => {
                      ctx.run(e.currentTarget, async () => {
                        const ok = await confirmDialog({
                          title: `删除预设「${p.name}」？`,
                          confirmText: "删除",
                          danger: true,
                        });
                        if (!ok) return;
                        await patchM16Settings({ skill_presets: removePreset(presets, p.name) }, false);
                        if (originalPresetName === p.name) {
                          presetDraft = presetDraftFromConfig(null);
                          originalPresetName = null;
                        }
                        await refreshSkills();
                      }).catch((err) => ctx.reportError(err));
                    }, { kind: "danger" }),
                  ),
                ),
              ),
            ),
          ),
    );

    const plan = skillState.plan;
    const planLines = plan
      ? [
          `规划结果：${plan.preset || "无"} · 状态：${plan.status}`,
          ...plan.steps.map((s) => `  槽${s.slot}：${s.previous_key || "空"} → ${s.ability_key}`),
        ]
      : ["规划结果：当前技能或角色等级未就绪"];

    const applyGate = skillApplyCanSubmit({
      overview: skillState,
      selectedPresetName: selectedPreset,
      confirmChecked: skillConfirm,
      running,
    });

    replace(
      skillCard,
      el("h2", { text: "战斗技能预设" }),
      el("p", {
        class: "hint",
        text: `当前角色等级：${skillState.player_level ?? "?"} · 当前 4 槽：${curSlots.map((s, i) => `${i}=${s || "空"}`).join("，")}`,
      }),
      el("div", { class: "stack" },
        switchRow("skill_preset_enabled", settings.skill_preset_enabled),
        switchRow("skill_auto_preset_enabled", settings.skill_auto_preset_enabled),
        switchRow("confirm_auto", settings.confirm_auto),
      ),
      el("h3", { text: "已配置预设" }),
      presetListEl,
      el("h3", { text: originalPresetName ? `编辑预设：${originalPresetName}` : "新建预设" }),
      el("div", { class: "toolbar" },
        field("预设名称", nameInput),
        field("最低角色等级（1–200）", minLvInput),
      ),
      el("div", { class: "settings-grid" },
        ...slotSelects.map((sel, i) => field(`槽位 ${i}`, sel)),
      ),
      el("div", { class: "button-row" },
        button("清空为新建", () => {
          presetDraft = presetDraftFromConfig(null);
          originalPresetName = null;
          renderSkill();
        }),
        button(originalPresetName ? "保存修改到预设列表" : "添加预设到列表", (e) => {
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
            presetDraft = presetDraftFromConfig(draft);
            originalPresetName = String(draft.name).trim();
            await refreshSkills();
          }).catch((err) => ctx.reportError(err));
        }, { kind: "primary" }),
      ),
      el("h3", { text: "手动应用与规划预览" }),
      field("选择要应用的预设", presetSel),
      el("div", { class: "mono-block", text: planLines.join("\n") }),
      el("label", { class: "check" }, skillConfirmCb, el("span", { text: "确认本次技能切换风险（confirm_risk）" })),
      button("立即应用技能预设（逐步备份与回读）", (e) => {
        ctx.run(e.currentTarget, async () => {
          const gate = skillApplyCanSubmit({
            overview: skillState,
            selectedPresetName: selectedPreset,
            confirmChecked: skillConfirm,
            running,
          });
          if (!gate.ok) {
            toast(gate.reason, "warn");
            return;
          }
          const ok = await confirmDialog({
            title: "确认应用技能预设？",
            body: [selectedPreset ? `指定预设：${selectedPreset}` : "按当前等级自动选最高可执行预设", M16_RISK_TEXT],
            confirmText: "应用预设",
            danger: true,
          });
          if (!ok) return;
          running = true;
          try {
            const body = { confirm_risk: true };
            if (selectedPreset) body.preset_name = selectedPreset;
            const res = await api.post("/m16/skills/apply", body);
            showResult("技能预设应用结果", res);
            await refreshSkills();
          } finally {
            running = false;
          }
        }).catch((err) => ctx.reportError(err));
      }, { kind: "primary", disabled: !applyGate.ok, title: applyGate.reason }),
      el("h3", { text: `技能目录（${abilities.length}）` }),
      el("p", { class: "hint", text: abilities.map((a) => `${a.key}(Lv${a.level_req},${a.learned ? `已学${a.learned_level}` : "未学"})`).join(" · ") }),
    );
  }

  async function refreshMerchant() {
    try {
      const q = merchantCurrencyText.trim()
        ? `?currency_asset=${encodeURIComponent(merchantCurrencyText.trim())}`
        : "";
      merchantState = await api.get(`/m16/merchant/overview${q}`);
      merchantError = "";
    } catch (err) {
      merchantError = String(err?.message || err);
    }
    renderMerchant();
  }

  function renderMerchant() {
    if (!merchantCard.isConnected && !merchantState) {
      // 初次渲染直接构建
    }
    const s = merchantState || { enabled: false, quotes: [], pending: null, budget: null };
    const currencyInput = el("input", {
      type: "text",
      value: merchantCurrencyText,
      placeholder: "留空 = 金币；填材料资源名 = 该材料/灵魂碎片货币",
      on: { change: (e) => { merchantCurrencyText = e.currentTarget.value; } },
    });
    const reserveInput = el("input", {
      type: "number", min: 0, value: merchantReserve,
      on: { change: (e) => { merchantReserve = Math.max(0, Number(e.currentTarget.value) || 0); } },
    });
    const countInput = el("input", {
      type: "number", min: 1, max: 20, value: merchantMaxCount,
      on: { change: (e) => { merchantMaxCount = parseIntClamped(e.currentTarget.value, 1, 1, 20); } },
    });
    const maxPriceInput = el("input", {
      type: "number", min: 1, max: 10000000, value: merchantMaxPrice,
      on: { change: (e) => { merchantMaxPrice = Math.max(1, Number(e.currentTarget.value) || 1); } },
    });
    const confirmCb = el("input", {
      type: "checkbox", checked: merchantConfirm,
      on: { change: (e) => { merchantConfirm = e.currentTarget.checked; } },
    });
    const quoteRows = (s.quotes || []).slice(0, 40).map((q) =>
      el("tr", {},
        el("td", { text: q.base_item_id }),
        el("td", { text: q.slot || "-" }),
        el("td", { text: String(q.price) })),
    );
    const gate = merchantRunCanSubmit({
      overview: s.quotes || merchantState ? { ...s, enabled: s.enabled === true } : null,
      confirmChecked: merchantConfirm,
      maxCount: merchantMaxCount,
      maxUnitPrice: merchantMaxPrice,
      running,
    });
    const swLabel = M16_SWITCH_LABELS.merchant_buy_enabled;
    const swCb = el("input", {
      type: "checkbox", checked: s.enabled === true,
      on: {
        change: (e) => {
          const next = e.currentTarget.checked;
          ctx.run(e.currentTarget, async () => {
            if (next) {
              const ok = await confirmDialog({
                title: `确认开启：${swLabel}`,
                body: [M16_RISK_TEXT],
                confirmText: "确认开启",
                danger: true,
              });
              if (!ok) { renderMerchant(); return; }
            }
            await patchM16Settings({ merchant_buy_enabled: next }, next);
            await refreshMerchant();
          }).catch((err) => ctx.reportError(err));
        },
      },
    });
    const children = [
      el("h2", { text: "神秘商人自动购买（原生单件购买）" }),
      el("p", {
        class: "hint",
        text: "仅本地离线角色；只购买物品字典中确定的基础商品（不调用随机十连赌博分支）。严格核对当前货币上下文（qtx），花材料货币时若当前商店货币不符直接拒绝，绝不退而错扣金币。逐件备份、核验与 pending 防重。",
      }),
      el("label", { class: "check" }, swCb, el("span", { text: swLabel })),
      el("div", { class: "toolbar" },
        field("货币资源名（可空）", currencyInput),
        field("保留货币 reserve_amount", reserveInput),
        field("最大件数（1–20）", countInput),
        field("单价上限", maxPriceInput),
      ),
      button("拉取最新报价与预算", (e) => {
        ctx.run(e.currentTarget, () => refreshMerchant()).catch((err) => ctx.reportError(err));
      }),
      el("p", { class: merchantError ? "error" : "hint", text: merchantError ? `报价读取提示：${merchantError}` : `当前可用预算货币量：${s.budget ?? "?"}` }),
    ];
    if (s.pending) {
      const p = s.pending;
      children.push(
        el("div", { class: "banner error", text: `存在未闭环购买标记：${p.intent_id}（${p.base_item_id}），新购买已冻结。请在游戏内核对后清除。` }),
        button("人工核对完成，清除购买 pending", (e) => {
          ctx.run(e.currentTarget, async () => {
            const ok = await confirmDialog({ title: "确认清除购买 pending？", confirmText: "清除", danger: true });
            if (!ok) return;
            await api.post("/m16/merchant/pending/clear", { confirm_risk: true, intent_id: p.intent_id });
            await refreshMerchant();
          }).catch((err) => ctx.reportError(err));
        }, { kind: "danger" }),
      );
    }
    children.push(
      el("table", { class: "data-table" },
        el("thead", el("tr", {}, el("th", { text: "商品 asset" }), el("th", { text: "部位" }), el("th", { text: "报价" }))),
        el("tbody", ...quoteRows)),
      el("label", { class: "check" }, confirmCb, el("span", { text: "确认本次神秘商人购买风险（confirm_risk）" })),
      button("执行自动购买（逐件备份与核验）", (e) => {
        ctx.run(e.currentTarget, async () => {
          const liveGate = merchantRunCanSubmit({
            overview: merchantState,
            confirmChecked: merchantConfirm,
            maxCount: merchantMaxCount,
            maxUnitPrice: merchantMaxPrice,
            running,
          });
          if (!liveGate.ok) { toast(liveGate.reason, "warn"); return; }
          const ok = await confirmDialog({
            title: "确认执行神秘商人自动购买？",
            body: [`币种：${merchantCurrencyText.trim() || "金币"}，最多 ${merchantMaxCount} 件（按保留线与预算截断）`, M16_RISK_TEXT],
            confirmText: "执行购买",
            danger: true,
          });
          if (!ok) return;
          running = true;
          try {
            const body = {
              currency_asset: merchantCurrencyText.trim() || null,
              reserve_amount: merchantReserve,
              max_count: merchantMaxCount,
              max_unit_price: merchantMaxPrice,
              confirm_risk: true,
            };
            const res = await api.post("/m16/merchant/run", body);
            showResult("神秘商人自动购买结果", res);
            await refreshMerchant();
          } finally {
            running = false;
          }
        }).catch((err) => ctx.reportError(err));
      }, { kind: "primary", disabled: !gate.ok, title: gate.reason }),
    );
    replace(merchantCard, ...children);
  }

  renderCraft();
  renderSkill();
  renderMerchant();

  return {
    refresh() {
      return refreshAll();
    },
    get lastResult() {
      return lastResult;
    },
  };
}
