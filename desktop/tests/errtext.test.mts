/**
 * errText 回归测试（Node 内置 test runner，无额外依赖）。
 *
 * 背景：Tauri 命令的 Err 载荷是序列化对象 { code, message }，前端曾用 String(e)
 * 直接拼接导致显示 "[object Object]"（用户实测反馈）。本测试锁定正确行为。
 *
 * 运行：npm run test:unit
 */
import test from "node:test";
import assert from "node:assert/strict";
import { errText, errTextMerged } from "../src/errors.ts";

test("Tauri 错误对象（真实载荷）提取 message 与 code", () => {
  const payload = {
    code: "BROWSER_COOKIE_UNAVAILABLE",
    message: "无法读取浏览器 Cookie：请先关闭该浏览器（运行时会锁定 Cookie 数据库）后重试",
  };
  assert.equal(
    errText(payload),
    "无法读取浏览器 Cookie：请先关闭该浏览器（运行时会锁定 Cookie 数据库）后重试（BROWSER_COOKIE_UNAVAILABLE）",
  );
});

test("字符串 / Error 实例 / 异常形状", () => {
  assert.equal(errText("some error"), "some error");
  assert.equal(errText(new Error("boom")), "boom");
  assert.equal(errText({ code: "NETWORK" }), "NETWORK");
  assert.equal(errText({ foo: 1 }), '{"foo":1}');
  assert.equal(errText(null), "null");
  assert.equal(errText(undefined), "undefined");
});

test("聚合文案：相同错误合并、不同错误逐条", () => {
  assert.equal(
    errTextMerged([
      ["Chrome", "请先关闭浏览器"],
      ["Edge", "请先关闭浏览器"],
    ]),
    "Chrome、Edge：请先关闭浏览器",
  );
  assert.equal(
    errTextMerged([
      ["Chrome", "锁库"],
      ["Edge", "未安装"],
    ]),
    "Chrome：锁库；Edge：未安装",
  );
  assert.equal(errTextMerged([]), "");
});
