// 掉落预览页纯函数测试：node --test crates/deskrawl-http/web-tests/
// 全部使用虚构数据。

import assert from "node:assert/strict";
import { describe, it } from "node:test";

import {
  formatGroupedInt,
  isSafeHexColor,
  planQtySuffix,
  planStatusMessage,
} from "../web/assets/logic.js";

describe("掉落预览纯函数", () => {
  it("formatGroupedInt 处理千分位、负数与非有限值", () => {
    assert.equal(formatGroupedInt(0), "0");
    assert.equal(formatGroupedInt(1234567), "1,234,567");
    assert.equal(formatGroupedInt(-98765), "-98,765");
    assert.equal(formatGroupedInt(12.8), "12");
    assert.equal(formatGroupedInt(Number.NaN), "0");
    assert.equal(formatGroupedInt(Number.POSITIVE_INFINITY), "0");
    assert.equal(formatGroupedInt(null), "0");
    assert.equal(formatGroupedInt(undefined), "0");
  });

  it("isSafeHexColor 只放行 #rrggbb", () => {
    assert.equal(isSafeHexColor("#ff8800"), true);
    assert.equal(isSafeHexColor("#ABCDEF"), true);
    assert.equal(isSafeHexColor("#fff"), false);
    assert.equal(isSafeHexColor("red"), false);
    assert.equal(isSafeHexColor("url(http://x)"), false);
    assert.equal(isSafeHexColor("#ff8800; color: red"), false);
    assert.equal(isSafeHexColor(null), false);
    assert.equal(isSafeHexColor(undefined), false);
  });

  it("planQtySuffix 只在 qty > 1 时显示", () => {
    assert.equal(planQtySuffix(3), "×3");
    assert.equal(planQtySuffix(1), "");
    assert.equal(planQtySuffix(0), "");
    assert.equal(planQtySuffix(-2), "");
    assert.equal(planQtySuffix(Number.NaN), "");
    assert.equal(planQtySuffix("3"), "");
  });

  it("planStatusMessage 优先 reason 并提供状态回退", () => {
    assert.equal(planStatusMessage({ status: "unavailable", reason: "当前角色不是在线角色" }), "当前角色不是在线角色");
    assert.match(planStatusMessage({ status: "unavailable", reason: null }), /在线角色进入战斗关卡/);
    assert.match(planStatusMessage({ status: "changing" }), /正在变化/);
    assert.equal(planStatusMessage(null), "暂无掉落预览数据。");
  });
});
