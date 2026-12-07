import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { normalizeCoverUrl } from "../src/covers.ts";

const desktopRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

function hasNormalizedCoverImage(sourcePath: string): boolean {
  const source = readFileSync(path.join(desktopRoot, sourcePath), "utf8");
  const imgTags = source.match(/<img\b[^>]*>/g) ?? [];
  return imgTags.some(
    (tag) =>
      /\bsrc\s*=\s*\{\s*normalizeCoverUrl\s*\(/.test(tag) &&
      /\breferrerPolicy\s*=\s*"no-referrer"/.test(tag),
  );
}

function readProductionHdslbDomain(): string {
  const sourcePath = path.join(desktopRoot, "src", "covers.ts");
  const source = readFileSync(sourcePath, "utf8");
  const domainMatch = source.match(
    /hostname\s*===\s*["']([a-z0-9.-]+)["']\s*\|\|\s*hostname\.endsWith\(\s*["']\.([a-z0-9.-]+)["']\s*\)/i,
  );
  assert.ok(domainMatch, "covers.ts 应包含可识别的 B 站图床根域判断");
  assert.equal(domainMatch[1], domainMatch[2], "covers.ts 的 apex 与子域判断应使用同一根域名");
  return domainMatch[1];
}

function readImgSrcSources(): string[] {
  const configPath = path.join(desktopRoot, "src-tauri", "tauri.conf.json");
  const config = JSON.parse(readFileSync(configPath, "utf8"));
  const csp: unknown = config?.app?.security?.csp;
  assert.equal(typeof csp, "string", "app.security.csp 应为字符串");

  const imgSrcDirective = csp
    .split(";")
    .map((directive: string) => directive.trim().split(/\s+/))
    .find(([name]: string[]) => name === "img-src");
  assert.ok(imgSrcDirective, "CSP 应包含 img-src 指令");
  return imgSrcDirective.slice(1);
}

function isHostSource(source: string): boolean {
  return /^(?:(?:https?|\*):\/\/)?(?:\*\.)?[a-z0-9.-]+(?::(?:\d+|\*))?(?:\/.*)?$/i.test(source);
}

function sourceAllowsUrl(source: string, urlValue: string, selfOrigin = "https://app.example"): boolean {
  const url = new URL(urlValue);
  if (source === "*") return true;
  if (source === "'self'") return url.origin === new URL(selfOrigin).origin;
  if (source === "data:") return url.protocol === "data:";
  if (/^[a-z][a-z0-9+.-]*:$/i.test(source)) {
    return url.protocol === source.toLowerCase();
  }

  const hostMatch = source.match(
    /^(?:(https?):\/\/)?(\*\.)?([a-z0-9.-]+)(?::(\d+|\*))?(?:\/.*)?$/i,
  );
  if (!hostMatch) return false;
  const [, scheme, wildcard, host, port] = hostMatch;
  if (scheme && url.protocol !== `${scheme.toLowerCase()}:`) return false;
  if (wildcard ? !url.hostname.endsWith(`.${host.toLowerCase()}`) : url.hostname !== host.toLowerCase()) {
    return false;
  }
  if (port && port !== "*" && url.port !== port) return false;
  return true;
}

function isHttpHostSource(source: string): boolean {
  return isHostSource(source) && !/^(?:https?|\*):$/i.test(source);
}

test("HomePage 封面 img 同时规范化 URL 并禁止发送 referrer", () => {
  assert.ok(
    hasNormalizedCoverImage(path.join("src", "pages", "HomePage.tsx")),
    "HomePage 封面 img 应同时使用 normalizeCoverUrl(...) 和 referrerPolicy=\"no-referrer\"",
  );
});

test("HistoryPage 封面 img 同时规范化 URL 并禁止发送 referrer", () => {
  assert.ok(
    hasNormalizedCoverImage(path.join("src", "pages", "HistoryPage.tsx")),
    "HistoryPage 封面 img 应同时使用 normalizeCoverUrl(...) 和 referrerPolicy=\"no-referrer\"",
  );
});

test("QueuePanel 封面 img 同时规范化 URL 并禁止发送 referrer", () => {
  assert.ok(
    hasNormalizedCoverImage(path.join("src", "components", "QueuePanel.tsx")),
    "QueuePanel 封面 img 应同时使用 normalizeCoverUrl(...) 和 referrerPolicy=\"no-referrer\"",
  );
});

test("Tauri CSP 的 img-src 实际允许规范化后的 B 站封面 URL", () => {
  const domain = readProductionHdslbDomain();
  const hosts = [domain, `i0.${domain}`, `i1.${domain}`, `i2.${domain}`];
  const normalizedUrls = hosts.map((host) => {
    const normalized = normalizeCoverUrl(`http://${host}/cover.jpg`);
    assert.equal(new URL(normalized).protocol, "https:", `${host} 的封面应被归一化为 HTTPS`);
    return normalized;
  });
  const sources = readImgSrcSources();

  for (const normalizedUrl of normalizedUrls) {
    assert.ok(
      sources.some((source) => sourceAllowsUrl(source, normalizedUrl)),
      `img-src 应允许 ${normalizedUrl}`,
    );
  }

  const hostSources = sources.filter(isHttpHostSource);
  const hostRuleCoversBili = hostSources.some((source) =>
    hosts.some((host) => sourceAllowsUrl(source, `https://${host}/cover.jpg`)),
  );
  assert.ok(
    sources.includes("https:") || hostRuleCoversBili,
    `img-src 应存在覆盖 ${domain} 封面 host 的来源规则`,
  );
  for (const source of hostSources) {
    if (hosts.some((host) => sourceAllowsUrl(source, `https://${host}/cover.jpg`))) {
      for (const host of hosts.slice(1)) {
        assert.ok(
          sourceAllowsUrl(source, `https://${host}/cover.jpg`),
          `域名来源 ${source} 应匹配真实子域 ${host}`,
        );
      }
    }
  }
});

test("Tauri CSP 的 img-src 不允许裸 http: 或通配符来源", () => {
  const sources = readImgSrcSources();
  assert.ok(!sources.includes("http:"), "img-src 不得包含裸 http: 来源");
  assert.ok(!sources.some((source) => source.includes("*")), "img-src 不得包含通配符来源");
});
