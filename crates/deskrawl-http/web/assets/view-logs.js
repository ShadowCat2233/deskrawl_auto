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

export function createLogs(ctx, root) {
  const { api } = ctx;
  const category = select(CATEGORIES, "", () => reload());
  const search = el("input", { type: "search", placeholder: "搜索说明文字" });
  const table = el("tbody");
  const status = el("p", { class: "muted small", attrs: { "aria-live": "polite" } });
  const pages = [];
  let entries = [];
  let hasMore = false;

  const older = button("更早", () => go(entries.at(-1)?.ts));
  const newest = button("回到最新", () => reload());

  replace(
    root,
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
      "table",
      { class: "table logs" },
      el("thead", {}, el("tr", {}, el("th", { text: "时间" }), el("th", { text: "级别" }), el("th", { text: "分类" }), el("th", { text: "说明" }))),
      table,
    ),
    el("div", { class: "pager" }, newest, older, status),
  );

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

  return { show: reload };
}
