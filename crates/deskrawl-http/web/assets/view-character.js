// 角色页（M11a）：已穿戴装备只读面板、角色基础信息与换装参考战力估算（仅供参考）。

import { fetchIconDataUrl, ApiError } from "./api.js";
import { button, el, icon, replace, select, toast } from "./dom.js";
import {
  categoryText,
  equipOwnerText,
  equipSlotText,
  formatPower,
  formatValue,
  isValidIconAsset,
  namedText,
  powerDeltaText,
  powerScoreText,
} from "./logic.js";

const CONTAINER_TEXT = { inventory: "背包", storage: "仓库" };
const MAX_CANDIDATES = 200;

const HERO_CLASS_LABELS = {
  Barbarian: "野蛮人",
  Mage: "法师",
  Monk: "武僧",
  Hunter: "猎人",
};

const PRIMARY_STAT_LABELS = {
  Strength: "力量",
  Dexterity: "敏捷",
  Intelligence: "智力",
  Vitality: "体能",
};

function heroNamedText(entry, fallbackMap) {
  if (!entry) return "";
  if (entry.label) return entry.label;
  return fallbackMap[entry.name] ?? namedText(entry);
}

// 候选装备的部位类型（EquipSlotType 常量名）→ 目标槽位（EquipSlotId）。戒指对应两个槽位。
function slotTypeName(slot) {
  return slot === "Ring1" || slot === "Ring2" ? "Ring" : slot;
}

export function createCharacter(ctx, root) {
  const { store, api } = ctx;
  let selectedSlot = null;

  const toolbar = el("div", { class: "toolbar" });
  const statusHost = el("div", { class: "messages", attrs: { "aria-live": "polite" } });
  const heroHost = el("div", { class: "character-hero" });
  const slotsHost = el("div", { class: "equip-grid", attrs: { "aria-label": "已穿戴装备" } });
  const detailHost = el("aside", { class: "detail character-detail", attrs: { "aria-live": "polite", "aria-label": "已穿戴装备详情" } });
  const candidatesHost = el("div", { class: "character-candidates" });

  replace(root, toolbar, statusHost, heroHost, el("div", { class: "inventory-layout" }, slotsHost, detailHost), candidatesHost);

  function makeIcon(asset, name) {
    const fallback = (name || "?").trim().slice(0, 1) || "?";
    const box = el("span", { class: "item-icon-box", attrs: { "aria-hidden": "true" } }, el("span", { class: "item-icon-fallback", text: fallback }));
    if (isValidIconAsset(asset)) {
      fetchIconDataUrl(asset).then((url) => {
        if (!url || !box.isConnected) return;
        replace(box, el("img", { class: "item-icon", attrs: { src: url, alt: "" } }));
      });
    }
    return box;
  }

  function selectedOrDefault() {
    const slots = store.character?.slots ?? [];
    if (selectedSlot && slots.some((s) => s.slot === selectedSlot)) {
      return selectedSlot;
    }
    return slots.find((s) => s.asset)?.slot ?? slots[0]?.slot ?? null;
  }

  function renderToolbar() {
    replace(
      toolbar,
      button("刷新角色", (e) => ctx.run(e.currentTarget, () => ctx.loadCharacter()), { iconName: "refresh", disabled: !ctx.connected() }),
      el("span", { class: "muted small", text: "已穿戴装备只读；换装参考战力仅为词条加权估算，不代表游戏内实际战力。" }),
    );
  }

  function renderStatus() {
    const data = store.character;
    if (!ctx.connected()) {
      replace(statusHost, el("p", { class: "banner", text: "尚未连接游戏。连接并进入角色后显示已穿戴装备。" }));
      return;
    }
    if (!data) {
      const info = store.characterError;
      replace(
        statusHost,
        el("p", { class: "banner banner-warn", text: info ? `读取角色装备失败：${info.message ?? "未知错误"}` : "正在读取角色装备……" }),
      );
      return;
    }
    const issues = data.issues ?? [];
    replace(statusHost, issues.length ? el("p", { class: "banner banner-warn", text: `部分信息读取失败：${issues.join("；")}` }) : null);
  }

  function renderHero() {
    const hero = store.character?.hero;
    if (!hero) {
      replace(heroHost);
      return;
    }
    const parts = [];
    if (hero.class) parts.push(`职业：${heroNamedText(hero.class, HERO_CLASS_LABELS)}`);
    if (hero.primary_stat) parts.push(`主属性：${heroNamedText(hero.primary_stat, PRIMARY_STAT_LABELS)}`);
    if (hero.level !== null && hero.level !== undefined) parts.push(`等级：${hero.level}`);
    if (hero.max_hp !== null && hero.max_hp !== undefined) parts.push(`生命：${hero.current_hp} / ${hero.max_hp}`);
    if (hero.max_mana !== null && hero.max_mana !== undefined) parts.push(`法力：${hero.current_mana} / ${hero.max_mana}`);
    replace(heroHost, el("section", { class: "card" }, el("h2", { text: "角色" }), el("p", { class: "character-stats", text: parts.join("，") || "未读取到角色信息" })));
  }

  function renderSlots() {
    const slots = store.character?.slots ?? [];
    const current = selectedOrDefault();
    if (!slots.length) {
      replace(slotsHost);
      return;
    }
    const cards = slots.map((slot) => {
      const label = equipSlotText(slot.slot);
      const empty = !slot.asset;
      const rarity = slot.instance?.rarity;
      const card = el(
        "button",
        {
          type: "button",
          class: ["equip-slot", slot.slot === current && "is-selected", empty && "is-empty"],
          attrs: { "aria-label": `${label}：${empty ? "空" : slot.name || "未知物品"}` },
          on: {
            click: () => {
              selectedSlot = slot.slot;
              renderSlots();
              renderDetail();
            },
          },
        },
        el("span", { class: "equip-slot-label", text: label }),
        empty ? el("span", { class: "equip-slot-empty", text: "空" }) : makeIcon(slot.asset, slot.name),
        el("span", { class: "equip-slot-name", text: empty ? "未装备" : slot.name || "未知物品" }),
        empty || !rarity ? null : el("span", { class: "muted small", text: namedText(rarity) }),
        empty ? null : el("span", { class: "muted small", text: slot.owner === "minion" ? "仆从装备" : "角色装备" }),
      );
      return card;
    });
    replace(slotsHost, ...cards);
  }

  function renderDetail() {
    const slots = store.character?.slots ?? [];
    const current = selectedOrDefault();
    const slot = slots.find((s) => s.slot === current);
    if (!slot) {
      replace(detailHost, el("p", { class: "muted", text: "选择一个槽位查看详情。" }));
      return;
    }
    if (!slot.asset) {
      replace(
        detailHost,
        el("h3", { text: equipSlotText(slot.slot) }),
        el("p", { class: "muted", text: "该槽位为空。" }),
      );
      return;
    }
    const definition = slot.definition;
    const instance = slot.instance;
    const parts = [
      el("h3", { text: slot.name || "未知物品" }),
      el("p", { class: "muted small", text: `${equipSlotText(slot.slot)} · ${equipOwnerText(slot.owner)} · ${categoryText(slot.category, store.catalog?.categories)}` }),
    ];
    if (definition) {
      parts.push(
        el(
          "dl",
          { class: "kv" },
          el("dt", { text: "类型" }),
          el("dd", { text: namedText(definition.item_type) }),
          el("dt", { text: "部位" }),
          el("dd", { text: namedText(definition.equip_slot) }),
          el("dt", { text: "基础品质" }),
          el("dd", { text: namedText(definition.base_rarity) }),
          el("dt", { text: "可用职业" }),
          el("dd", { text: (definition.classes?.names ?? []).join("、") || "—" }),
        ),
      );
    }
    if (instance) {
      const flags = [];
      if (instance.is_ancient) flags.push("远古");
      if (instance.is_black_mist) flags.push("黑雾");
      if (instance.locked) flags.push("已锁定");
      parts.push(
        el(
          "p",
          { class: "small" },
          `物品等级 ${instance.item_level} · 品质 ${namedText(instance.rarity)}${flags.length ? ` · ${flags.join("、")}` : ""}`,
        ),
      );
      const affixes = instance.affixes ?? [];
      if (affixes.length) {
        parts.push(
          el(
            "ul",
            { class: "affix-list" },
            ...affixes.map((a) =>
              el("li", {
                text: `${a.stat_label || namedText(a.stat)}（${a.kind?.name ?? "?"}）：${a.value === null ? "数值无效" : formatValue(a.value)}`,
              }),
            ),
          ),
        );
      } else {
        parts.push(el("p", { class: "muted small", text: "没有词条。" }));
      }
    }
    if (slot.power) {
      parts.push(el("p", { class: "small", text: `参考战力：${powerScoreText(slot.power)}` }));
    }
    replace(detailHost, ...parts);
  }

  function ruleSelect() {
    const rules = store.rules?.document?.rules ?? [];
    if (!rules.length) {
      return null;
    }
    return select(
      rules.map((r) => ({ value: r.id, label: r.name })),
      rules[0].id,
    );
  }

  function renderCandidates() {
    const data = store.character;
    if (!data) {
      replace(candidatesHost);
      return;
    }
    const candidates = data.candidates ?? [];
    const header = el(
      "div",
      {},
      el("h2", { text: `换装参考战力（候选 ${candidates.length} 件）` }),
      el("p", { class: "banner", text: data.disclaimer ?? "换装参考战力仅供参考。" }),
    );
    if (!candidates.length) {
      replace(candidatesHost, el("section", { class: "card" }, header, el("p", { class: "muted", text: "背包与仓库中没有可换装的候选装备。" })));
      return;
    }
    const rules = store.rules?.document?.rules ?? [];
    const sharedSelect = ruleSelect();
    const rows = candidates.slice(0, MAX_CANDIDATES).map((cand) => {
      const comparisons = (cand.comparisons ?? []).map((cmp) => {
        const slotLabel = equipSlotText(cmp.slot);
        const copyButton = sharedSelect
          ? button(
              `复制规则到${slotLabel}`,
              (e) =>
                ctx.run(e.currentTarget, async () => {
                  try {
                    const result = await api.post("/rules/copy", {
                      rule_id: sharedSelect.value,
                      equip_slot: slotTypeName(cmp.slot),
                      expected_revision: store.rules?.revision ?? "",
                    });
                    toast(`已复制为规则“${result.rule?.name ?? ""}”（${slotLabel}）。`, "ok");
                    await ctx.loadRules();
                  } catch (err) {
                    if (err instanceof ApiError) {
                      ctx.reportError(err);
                    } else {
                      throw err;
                    }
                  }
                }),
              { iconName: "plus", kind: "ghost" },
            )
          : null;
        return el(
          "li",
          {},
          el(
            "span",
            { text: `${slotLabel}：${powerDeltaText(cmp.delta)}（${formatPower(cmp.current?.total)} → ${formatPower(cmp.candidate?.total)}）` },
          ),
          copyButton,
        );
      });
      return el(
        "li",
        { class: "character-candidate" },
        el("p", {}, el("strong", { text: cand.name || "未知物品" }), el("span", { class: "muted small", text: ` · ${CONTAINER_TEXT[cand.container] ?? cand.container} 第 ${cand.index + 1} 格 · ${equipOwnerText(cand.owner)}` })),
        el("ul", { class: "compare-list" }, ...comparisons),
      );
    });
    replace(
      candidatesHost,
      el(
        "section",
        { class: "card" },
        header,
        sharedSelect
          ? el("div", { class: "toolbar" }, el("label", { class: "form-row" }, el("span", { text: "复制来源规则" }), sharedSelect))
          : el("p", { class: "muted small", text: "还没有规则可复制；先在“规则”页新建一条规则。" }),
        el("ul", { class: "candidate-list" }, ...rows),
        candidates.length > MAX_CANDIDATES ? el("p", { class: "muted small", text: `只列出前 ${MAX_CANDIDATES} 件。` }) : null,
      ),
    );
  }

  function render() {
    renderToolbar();
    renderStatus();
    renderHero();
    renderSlots();
    renderDetail();
    renderCandidates();
  }

  ctx.onChange((change) => {
    if (["character", "catalog", "rules", "state", "snapshot"].includes(change)) {
      render();
    }
  });

  return {
    show() {
      if (ctx.connected() && !store.character) {
        ctx.loadCharacter();
      }
      render();
    },
  };
}
