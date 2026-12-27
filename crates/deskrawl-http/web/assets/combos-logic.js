// 词条组合纯逻辑（不依赖 DOM，供页面与 Node 测试共用）。

export const MAX_LOCK_BATCH = 50;

export const COMBO_ACTION_TEXT = {
  lock: "锁定",
  mark: "仅标记",
};

const OPS = ["gte", "lte", "between"];

export function groupKeyOf(group) {
  return `${group?.equip_slot ?? ""}::${group?.asset ?? ""}`;
}

export function emptyCondition() {
  return { stat: "", kind: null, op: "gte", value: 0 };
}

export function emptyComboDraft(name = "新词条组合") {
  return {
    id: "",
    name,
    enabled: true,
    action: "lock",
    rarities: [],
    main: [],
    sub: [],
    sub_min_hits: 0,
    pool: [],
    pool_min_hits: 0,
  };
}

export function draftFromCombo(group, combo) {
  const clone = JSON.parse(JSON.stringify(combo));
  return {
    group: {
      equip_slot: String(group?.equip_slot ?? ""),
      asset: group?.asset ?? null,
    },
    combo: {
      id: clone.id ?? "",
      name: clone.name ?? "",
      enabled: clone.enabled !== false,
      action: clone.action === "mark" ? "mark" : "lock",
      rarities: Array.isArray(clone.rarities) ? [...clone.rarities] : [],
      main: Array.isArray(clone.main) ? clone.main : [],
      sub: Array.isArray(clone.sub) ? clone.sub : [],
      sub_min_hits: Number.isInteger(clone.sub_min_hits) ? clone.sub_min_hits : (clone.sub?.length ?? 0),
      pool: Array.isArray(clone.pool) ? clone.pool : [],
      pool_min_hits: Number.isInteger(clone.pool_min_hits) ? clone.pool_min_hits : 0,
    },
  };
}

export function draftToDraftPayload(draft) {
  // 预演草稿不携带持久化语义 id（后端自动补临时 id）。
  return draftToSavePayload(draft, { includeId: false });
}

function toFinite(v) {
  if (v === null || v === undefined || v === "") {
    return NaN;
  }
  const n = Number(v);
  return Number.isFinite(n) ? n : NaN;
}

function normalizePool(list, label, errors) {
  const out = [];
  if (!Array.isArray(list)) {
    errors.push(`${label}应为数组`);
    return out;
  }
  list.forEach((raw, i) => {
    const pos = `${label}第 ${i + 1} 条`;
    if (!raw || typeof raw !== "object") {
      errors.push(`${pos}格式不正确`);
      return;
    }
    const stat = String(raw.stat ?? "").trim();
    if (!stat) {
      errors.push(`${pos}未选择属性`);
      return;
    }
    const op = String(raw.op ?? "gte");
    if (!OPS.includes(op)) {
      errors.push(`${pos}运算方式无效`);
      return;
    }
    const value = toFinite(raw.value);
    if (!Number.isFinite(value)) {
      errors.push(`${pos}数值无效`);
      return;
    }
    const cond = { stat, kind: raw.kind ? String(raw.kind) : null, op, value };
    if (op === "between") {
      const value2 = toFinite(raw.value2);
      if (!Number.isFinite(value2) || value2 < value) {
        errors.push(`${pos}区间上限缺失或小于下限`);
        return;
      }
      cond.value2 = value2;
    }
    out.push(cond);
  });
  return out;
}

function normalizeHits(raw, fallback, max, label, errors) {
  if (raw === undefined || raw === null || raw === "") {
    return fallback;
  }
  const n = Number(raw);
  if (!Number.isInteger(n) || n < 0 || n > max) {
    errors.push(`${label}应为 0 到 ${max} 之间的整数`);
    return fallback;
  }
  return n;
}

// 把编辑器草稿转换为接口负载；返回 {ok, error?, group?, combo?}。
export function draftToSavePayload(draft, { includeId = true } = {}) {
  const errors = [];
  const equipSlot = String(draft?.group?.equip_slot ?? "").trim();
  if (!equipSlot) {
    errors.push("请选择装备部位");
  }
  const rawAsset = draft?.group?.asset;
  const asset = typeof rawAsset === "string" && rawAsset.trim() ? rawAsset.trim() : null;

  const c = draft?.combo ?? {};
  const name = String(c.name ?? "").trim();
  if (!name || name.length > 64) {
    errors.push("组合名称长度应为 1–64 个字符");
  }
  const action = c.action === "mark" ? "mark" : "lock";
  const rarities = Array.isArray(c.rarities) ? [...new Set(c.rarities.filter((r) => typeof r === "string" && r))] : [];

  const main = normalizePool(c.main ?? [], "主词条：", errors);
  const sub = normalizePool(c.sub ?? [], "副词条：", errors);
  const pool = normalizePool(c.pool ?? [], "随机词条池：", errors);
  if (main.length + sub.length + pool.length > 32) {
    errors.push("三个条件池合计最多 32 条条件");
  }
  const subMinHits = normalizeHits(c.sub_min_hits, sub.length, sub.length, "副词条至少命中数", errors);
  const poolMinHits = normalizeHits(c.pool_min_hits, 0, pool.length, "随机池至少命中数", errors);

  if (errors.length > 0) {
    return { ok: false, error: errors.join("；") };
  }
  const combo = {
    name,
    enabled: c.enabled !== false,
    action,
    rarities,
    main,
    sub,
    sub_min_hits: subMinHits,
    pool,
    pool_min_hits: poolMinHits,
  };
  if (includeId && typeof c.id === "string" && c.id.trim()) {
    combo.id = c.id.trim();
  }
  return { ok: true, group: { equip_slot: equipSlot, asset }, combo };
}

export function comboSummaryText(combo, statLabel = (s) => s) {
  const parts = [];
  const poolPart = (label, list, minHits, isMain = false) => {
    if (!list || list.length === 0 || minHits === 0) {
      return `${label}不限`;
    }
    const first = list[0];
    const desc = first ? `${statLabel(first.stat)} ${first.op === "gte" ? "≥" : first.op === "lte" ? "≤" : "区间"} ${first.value}` : "";
    const rule = isMain ? `全中 ${list.length} 条` : `至少 ${minHits}/${list.length} 条`;
    return `${label}${rule}${desc ? `（${desc}${list.length > 1 ? " 等" : ""}）` : ""}`;
  };
  const subMin = Number.isInteger(combo?.sub_min_hits) ? combo.sub_min_hits : (combo?.sub?.length ?? 0);
  const poolMin = Number.isInteger(combo?.pool_min_hits) ? combo.pool_min_hits : 0;
  parts.push(poolPart("主", combo?.main ?? [], (combo?.main?.length ?? 0), true));
  parts.push(poolPart("副", combo?.sub ?? [], subMin));
  parts.push(poolPart("随机", combo?.pool ?? [], poolMin));
  const rarities = combo?.rarities?.length ? `品质限 ${combo.rarities.length} 类` : "不限品质";
  return `${rarities}｜${parts.join("｜")}`;
}

// 复制目标多行文本解析：每行（或逗号分隔）一个目标资源名；特殊记号 "*" 表示“部位通用分组”。
export function buildTargetsFromText(equipSlot, text) {
  const slot = String(equipSlot ?? "").trim();
  if (!slot) {
    return { ok: false, error: "缺少目标装备部位" };
  }
  const tokens = String(text ?? "")
    .split(/[\n,，、]+/)
    .map((s) => s.trim())
    .filter(Boolean);
  const targets = [];
  const seen = new Set();
  for (const token of tokens) {
    const asset = token === "*" ? null : token;
    const key = `${slot}::${asset ?? ""}`;
    if (!seen.has(key)) {
      seen.add(key);
      targets.push({ equip_slot: slot, asset });
    }
  }
  if (targets.length === 0) {
    return { ok: false, error: "请至少填写一个目标资源名（或用 * 表示部位通用分组），或改用自动同部位目标" };
  }
  return { ok: true, targets };
}

// 从快照与目录中收集某部位出现过的全部资源名（去重排序），供输入提示与预览选择。
export function assetsForEquipSlot(snapshotOrWrapped, equipSlotName, catalog) {
  const containers =
    snapshotOrWrapped?.containers ??
    snapshotOrWrapped?.snapshot?.containers ??
    [];
  const slotEnum = (catalog?.enums?.EquipSlot ?? []).find((e) => e.name === equipSlotName);
  const slotVal = slotEnum?.value;
  const out = new Set();
  for (const container of containers) {
    for (const slot of container.slots ?? []) {
      const def = slot.item;
      if (!def || !def.asset) {
        continue;
      }
      if (slotVal !== undefined && Number(def.equip_slot) !== Number(slotVal)) {
        continue;
      }
      out.add(def.asset);
    }
  }
  return [...out].sort();
}

// 从预览结果收集可执行的锁定目标（action=lock、verdict=match、未锁定），去重并限制单批上限。
export function lockTargetsFromPreview(combos, selectedIds = null, maxBatch = MAX_LOCK_BATCH) {
  const wanted = selectedIds === null || selectedIds === undefined ? null : new Set(selectedIds);
  const seen = new Set();
  const items = [];
  let totalFound = 0;
  for (const combo of combos ?? []) {
    if (wanted && !wanted.has(combo.id)) {
      continue;
    }
    if (combo.valid === false || combo.action !== "lock") {
      continue;
    }
    for (const item of combo.items ?? []) {
      if (item.verdict !== "match" || item.locked) {
        continue;
      }
      const key = `${item.container}:${item.index}`;
      if (seen.has(key)) {
        continue;
      }
      seen.add(key);
      totalFound += 1;
      if (items.length < maxBatch) {
        items.push({
          container: item.container,
          index: item.index,
          uid_digest: item.uid_digest ?? null,
        });
      }
    }
  }
  return { items, totalFound, truncated: Math.max(0, totalFound - items.length) };
}

export function enumLabel(options, value) {
  const found = (options ?? []).find((o) => o.value === value);
  return found ? found.label : String(value ?? "");
}

export function equipSlotOptions(catalog) {
  return (catalog?.enums?.EquipSlot ?? []).map((e) => ({
    value: e.name,
    label: e.label ? `${e.label}（${e.name}）` : e.name,
  }));
}

export function statLabelLookup(catalog) {
  // 兼容直接由后端 /catalog 返回的 Stat 枚举标签（无需本地化字典也可工作）。
  const stats = catalog?.enums?.Stat ?? [];
  const map = new Map(stats.map((e) => [e.name, e.label || e.name]));
  return (name) => map.get(name) || name;
}
