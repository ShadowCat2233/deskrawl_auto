// 刷图统计页纯函数测试：node --test crates/deskrawl-http/web-tests/
// 全部使用虚构数据。

import assert from "node:assert/strict";
import { describe, it } from "node:test";

import {
  farmOverviewQuery,
  farmPrimaryMetric,
  farmSessionStateLabel,
  filterFarmAssetRows,
  formatCompactInt,
  formatDurationMs,
  xpBasisLabel,
  xpBasisTone,
} from "../web/assets/logic.js";

describe("刷图统计纯展示辅助函数", () => {
  it("formatCompactInt 万/亿缩写与千分位回退", () => {
    assert.equal(formatCompactInt(0), "0");
    assert.equal(formatCompactInt(9999), "9,999");
    assert.equal(formatCompactInt(12345), "1.2万");
    assert.equal(formatCompactInt(25000), "2.5万");
    assert.equal(formatCompactInt(120000000), "1.2亿");
    assert.equal(formatCompactInt(-25000), "-2.5万");
    assert.equal(formatCompactInt(Number.NaN), "0");
    assert.equal(formatCompactInt(null), "0");
    assert.equal(formatCompactInt("12345"), "0");
  });

  it("formatDurationMs 毫秒/秒/分格式化", () => {
    assert.equal(formatDurationMs(500), "500 毫秒");
    assert.equal(formatDurationMs(1200), "1.2 秒");
    assert.equal(formatDurationMs(12000), "12 秒");
    assert.equal(formatDurationMs(120000), "2 分");
    assert.equal(formatDurationMs(125000), "2 分 5 秒");
    assert.equal(formatDurationMs(-1), "—");
    assert.equal(formatDurationMs(undefined), "—");
  });

  it("会话状态与经验口径标签映射", () => {
    assert.equal(farmSessionStateLabel("idle"), "未开始");
    assert.equal(farmSessionStateLabel("running"), "统计中");
    assert.equal(farmSessionStateLabel("stopped"), "已暂停");
    assert.equal(farmSessionStateLabel("bogus"), "未知状态");

    assert.equal(xpBasisLabel("planned"), "计划物化经验");
    assert.equal(xpBasisLabel("encounter_template"), "遭遇模板估算");
    assert.equal(xpBasisLabel("level_formula"), "等级公式估算");
    assert.equal(xpBasisTone("planned"), "ok");
    assert.equal(xpBasisTone("encounter_template"), "warn");
    assert.equal(xpBasisTone("level_formula"), "muted");
  });

  it("filterFarmAssetRows 名称/资源名过滤且上限 300 条", () => {
    const rows = Array.from({ length: 400 }, (_, i) => ({
      asset: `Item_${i}`,
      item_name: i % 2 === 0 ? `长刀 ${i}` : `宝石 ${i}`,
    }));
    const capped = filterFarmAssetRows(rows, "", 300);
    assert.equal(capped.totalMatched, 400);
    assert.equal(capped.rows.length, 300);

    const filtered = filterFarmAssetRows(rows, "长刀", 300);
    assert.equal(filtered.totalMatched, 200);
    assert.equal(filtered.rows.length, 200);

    const byAsset = filterFarmAssetRows(rows, "item_399", 300);
    assert.equal(byAsset.totalMatched, 1);
    assert.equal(byAsset.rows[0].asset, "Item_399");
    assert.deepEqual(filterFarmAssetRows(null, ""), { totalMatched: 0, rows: [] });
  });

  it("farmPrimaryMetric 四种模式/指标组合", () => {
    const m = { xp_per_hour: 123456, gold_per_hour: 54321, xp_in_fixed: 6789, gold_in_fixed: 4321 };
    assert.deepEqual(farmPrimaryMetric(m, { mode: "efficiency", metric: "xp", fixed_secs: 3600 }),
      { value: 123456, text: "12.3万", unit: "经验/小时" });
    assert.equal(farmPrimaryMetric(m, { mode: "efficiency", metric: "gold", fixed_secs: 3600 }).unit, "金币/小时");
    assert.equal(farmPrimaryMetric(m, { mode: "fixed", metric: "xp", fixed_secs: 3600 }).value, 6789);
    assert.equal(farmPrimaryMetric(m, { mode: "fixed", metric: "gold", fixed_secs: 3600 }).value, 4321);
  });

  it("farmOverviewQuery 生成合法查询串", () => {
    const q = farmOverviewQuery({
      mode: "fixed", metric: "gold", fixed_secs: 600, default_duration_secs: 90, xp_gain: 0.25, include_ineligible: true,
    });
    assert.equal(q, "?mode=fixed&metric=gold&fixed_secs=600&default_duration_secs=90&xp_gain=0.25&include_ineligible=true");
  });
});
