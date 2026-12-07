/**
 * normalizeCoverUrl 回归测试（Node 内置 test runner，无额外依赖）。
 *
 * 背景：B 站封面 URL 是 http://*.hdslb.com，会被 CSP 的 img-src HTTPS-only
 * 拦截；hdslb 支持 https，故仅对 hdslb 图床做 http→https 升级，其余一律原样。
 * 运行：npm run test:unit
 */
import test from "node:test";
import assert from "node:assert/strict";
import { normalizeCoverUrl } from "../src/covers.ts";

test("hdslb http 升级为 https（i0 子域）", () => {
  assert.equal(
    normalizeCoverUrl("http://i0.hdslb.com/bfs/archive/e0fff47818224cf8016d5743fb8b35a2c3812eb8.jpg"),
    "https://i0.hdslb.com/bfs/archive/e0fff47818224cf8016d5743fb8b35a2c3812eb8.jpg",
  );
});

test("hdslb http 升级为 https（i1/i2 等其他子域）", () => {
  assert.equal(
    normalizeCoverUrl("http://i1.hdslb.com/bfs/archive/81ecaaaadf727fc01b274a4323f1f095b6422808.jpg"),
    "https://i1.hdslb.com/bfs/archive/81ecaaaadf727fc01b274a4323f1f095b6422808.jpg",
  );
  assert.equal(
    normalizeCoverUrl("http://i2.hdslb.com/bfs/archive/4b1933135dc70461cc5547fc87e2c2eb5edd94ea.jpg"),
    "https://i2.hdslb.com/bfs/archive/4b1933135dc70461cc5547fc87e2c2eb5edd94ea.jpg",
  );
});

test("hdslb 已是 https 保持不变", () => {
  const u = "https://i0.hdslb.com/bfs/archive/e0fff47818224cf8016d5743fb8b35a2c3812eb8.jpg";
  assert.equal(normalizeCoverUrl(u), u);
});

test("非 hdslb 的 http URL 原样返回（不受影响）", () => {
  const douyin = "http://p95-zjwztc-sign.douyinpic.com/tos-cn-p-0015/abc~tplv-xyz";
  assert.equal(normalizeCoverUrl(douyin), douyin);
  const yt = "http://i.ytimg.com/vi/abc/maxresdefault.jpg";
  assert.equal(normalizeCoverUrl(yt), yt);
  const evil = "http://evil.example.com/?u=http://i0.hdslb.com/x.jpg";
  assert.equal(normalizeCoverUrl(evil), evil);
});

test("hdslb 伪装主机名不升级（后缀匹配而非子串）", () => {
  const fake = "http://i0.hdslb.com.evil.example.com/x.jpg";
  assert.equal(normalizeCoverUrl(fake), fake);
});

test("空值保持原行为", () => {
  assert.equal(normalizeCoverUrl(""), "");
});

test("非法字符串不抛异常，保持原值", () => {
  assert.equal(normalizeCoverUrl("not a url"), "not a url");
  assert.equal(normalizeCoverUrl("http://"), "http://");
  assert.equal(normalizeCoverUrl("://missing"), "://missing");
});
