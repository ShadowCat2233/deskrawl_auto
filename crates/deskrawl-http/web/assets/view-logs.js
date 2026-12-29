// 日志页：分类筛选、搜索、向前翻页。

import { button, el, field, replace, select } from "./dom.js";
import { formatTime, logQueryString } from "./logic.js";

const PAGE = 50;
const CATEGORIES = [
  { value: "", label: "全部分类" },
  { value: "rules", label: "规则" },
  { value: "writes", label: "写入" },
  { value: "managed", label: "托管" },
  { value: "executor", label: "执行器" },
  { value: "steam", label: "Steam" },
  { value: "adapt", label: "适配" },
  { value: "settings", label: "设置" },
  { value: "update", label: "更新" },
  { value: "shell", label: "托盘与热键" },
];
const LEVEL_TEXT = { info: "信息", warn: "警告", error: "错误", debug: "调试" };
const LEDGER_KINDS = [
  { value: "", label: "全部物品流水" },
  { value: "gain", label: "物品获取 / 数量增加" },
  { value: "remove", label: "物品移除" },
  { value: "consume", label: "数量减少 / 消耗" },
  { value: "lock", label: "锁定" },
  { value: "unlock", label: "解锁" },
];
const LEDGER_KIND_TEXT = { gain: "获取", remove: "移除", consume: "消耗", lock: "锁定", unlock: "解锁" };

export function createLogs(ctx, root) {
  const { api } = ctx;
  const category = select(CATEGORIES, "", () => reload());
  const search = el("input", { type: "search", placeholder: "搜索说明文字" });
  const table = el("tbody");
  const status = el("p", { class: "muted small", attrs: { "aria-live": "polite" } });
  const pages = [];
  let entries = [];
  let hasMore = false;

  const ledgerKind = select(LEDGER_KINDS, "", () => loadLedger());
  const ledgerBody = el("tbody");
  const ledgerStatus = el("p", { class: "muted small", attrs: { "aria-live": "polite" } });
  const ledgerRefresh = button("刷新台账", () => loadLedger());

  const older = button("更早", () => go(entries.at(-1)?.ts));
  const newest = button("回到最新", () => reload());

  replace(
    root,
    el(
      "section",
      { class: "ledger-block" },
      el("h2", { text: "物品流转台账" }),
      el("p", { class: "muted small", text: "连接后以首次清单为基线，记录之后观测到的新增、移除、数量变化与锁定状态变化；保存在本机，重启后仍可查看。" }),
      el("div", { class: "toolbar" }, field("类别", ledgerKind), ledgerRefresh),
      el(
        "div",
        { class: "table-wrap" },
        el(
          "table",
          { class: "table logs ledger" },
          el("thead", {}, el("tr", {}, el("th", { text: "时间" }), el("th", { text: "类型" }), el("th", { text: "物品" }), el("th", { text: "数量" }), el("th", { text: "位置" }), el("th", { text: "结果" }))),
          ledgerBody,
        ),
      ),
      ledgerStatus,
    ),
    el(
      "section",
      { class: "card" },
      el("h2", { text: "运行日志" }),
      el(
        "form",
        {
          class: "toolbar",
          on: {
            submit: (e) => {
              e.preventDefault();
              reload();
            },
          },
        },
        field("分类", category),
        field("搜索", search),
        el("button", { type: "submit", class: "btn btn-primary", text: "查询" }),
      ),
      el(
        "div",
        { class: "table-wrap" },
        el(
          "table",
          { class: "table logs" },
          el("thead", {}, el("tr", {}, el("th", { text: "时间" }), el("th", { text: "级别" }), el("th", { text: "分类" }), el("th", { text: "说明" }))),
          table,
        ),
      ),
      el("div", { class: "pager" }, newest, older, status),
    ),
  );

  async function loadLedger() {
    try {
      const result = await api.get(`/ledger?limit=200${ledgerKind.value ? `&kind=${encodeURIComponent(ledgerKind.value)}` : ""}`);
      const rows = result.entries ?? [];
      replace(ledgerBody);
      for (const entry of rows) {
        const source = entry.source ?? {};
        ledgerBody.append(
          el(
            "tr",
            { data: { kind: entry.kind } },
            el("td", { class: "nowrap", text: formatTime(entry.time) }),
            el("td", { text: LEDGER_KIND_TEXT[entry.kind] ?? entry.kind }),
            el("td", { text: entry.item ?? "" }),
            el("td", { text: String(entry.count ?? "") }),
            el("td", { text: `${source.container === "storage" ? "仓库" : "背包"} 第 ${Number(source.index ?? 0) + 1} 格` }),
            el("td", { text: entry.result === "observed" ? "观测" : String(entry.result ?? "") }),
          ),
        );
      }
      if (!rows.length) {
        ledgerBody.append(el("tr", {}, el("td", { attrs: { colspan: 6 }, class: "muted", text: "暂无物品流水记录。" })));
      }
      ledgerStatus.textContent = `共 ${result.total ?? rows.length} 条，显示最近 ${rows.length} 条`;
    } catch (err) {
      ctx.reportError(err);
    }
  }

  async function fetchPage(before) {
    const query = logQueryString({ category: category.value, query: search.value.trim(), before, limit: PAGE });
    return api.get(`/logs${query}`);
  }

  async function go(before) {
    if (!before) return;
    try {
      const result = await fetchPage(before);
      pages.push(before);
      show(result);
    } catch (err) {
      ctx.reportError(err);
    }
  }

  async function reload() {
    pages.length = 0;
    try {
      show(await fetchPage(undefined));
    } catch (err) {
      ctx.reportError(err);
    }
  }

  function show(result) {
    entries = result.entries ?? [];
    hasMore = entries.length === PAGE;
    replace(table);
    for (const entry of entries) {
      table.append(
        el(
          "tr",
          { data: { level: entry.level } },
          el("td", { class: "nowrap", text: formatTime(entry.ts) }),
          el("td", { text: LEVEL_TEXT[entry.level] ?? entry.level }),
          el("td", { text: CATEGORIES.find((c) => c.value === entry.category)?.label ?? entry.category }),
          el("td", { text: entry.message }),
        ),
      );
    }
    if (!entries.length) {
      table.append(el("tr", {}, el("td", { attrs: { colspan: 4 }, class: "muted", text: "没有符合条件的日志。" })));
    }
    older.disabled = !hasMore;
    newest.disabled = pages.length === 0;
    const skipped = result.skipped_lines ? `，跳过 ${result.skipped_lines} 行损坏记录` : "";
    status.textContent = `第 ${pages.length + 1} 页，本页 ${entries.length} 条${skipped}`;
  }

  return { show: () => { reload(); loadLedger(); } };
}
