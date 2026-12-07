/**
 * 国际化（i18n）自动化校验与功能回归测试：
 * 1) 中英文语言资源键完整性、类型一致性、非空性及插值变量对齐检查；
 * 2) shared/error-codes.json 全部错误码覆盖检查；
 * 3) 源码静态扫描：检查无效翻译键；
 * 4) 源码静态扫描：检查 UI 组件/页面中残留的硬编码中文文案；
 * 5) 运行时切换、本地化格式化、错误翻译与持久化读写测试。
 */
import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

import zhCN from "../src/i18n/locales/zh-CN.json" with { type: "json" };
import enUS from "../src/i18n/locales/en-US.json" with { type: "json" };
import errorCodesContract from "../../shared/error-codes.json" with { type: "json" };
import {
  changeAppLanguage,
  DEFAULT_LANGUAGE,
  getCurrentLanguage,
  i18n,
  LANGUAGE_STORAGE_KEY,
  normalizeLanguage,
  readStoredLanguage,
  writeStoredLanguage,
} from "../src/i18n/index.ts";
import { formatEta } from "../src/format.ts";
import { errText, errTextMerged, formatTaskError } from "../src/errors.ts";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const SRC_DIR = path.resolve(__dirname, "../src");

/** 递归拍平 JSON 对象为 dot-path → 叶子值（字符串或字符串数组） */
function flattenLocale(obj: Record<string, unknown>, prefix = ""): Map<string, string | string[]> {
  const out = new Map<string, string | string[]>();
  for (const [k, v] of Object.entries(obj)) {
    const key = prefix ? `${prefix}.${k}` : k;
    if (typeof v === "string") {
      out.set(key, v);
    } else if (Array.isArray(v)) {
      assert.ok(
        v.every((item) => typeof item === "string"),
        `语言资源数组必须全为字符串: ${key}`,
      );
      out.set(key, v as string[]);
    } else if (v && typeof v === "object") {
      for (const [subKey, subVal] of flattenLocale(v as Record<string, unknown>, key)) {
        out.set(subKey, subVal);
      }
    } else {
      assert.fail(`语言资源含不支持的值类型: ${key}`);
    }
  }
  return out;
}

/** 提取 i18next 插值占位符（如 {{n}}, {{url}}） */
function extractPlaceholders(text: string): string[] {
  const matches = [...text.matchAll(/\{\{\s*([a-zA-Z0-9_]+)\s*\}\}/g)].map((m) => m[1]!);
  return [...new Set(matches)].sort();
}

/** 递归收集目录下所有 .ts / .tsx 文件 */
function listSourceFiles(dir: string): string[] {
  const out: string[] = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      out.push(...listSourceFiles(full));
    } else if (/\.(ts|tsx)$/.test(entry.name) && !entry.name.endsWith(".d.ts")) {
      out.push(full);
    }
  }
  return out;
}

/** 剥离源码中的单行与多行注释（避免注释中的中文触发误报） */
function stripComments(source: string): string {
  // 简化状态机：跳过字符串字面量与模板字符串内容，仅移除 // 与 /* ... */ 注释
  let out = "";
  let i = 0;
  const n = source.length;
  while (i < n) {
    const ch = source[i]!;
    const next = source[i + 1];
    if (ch === "'" || ch === '"' || ch === "`") {
      const quote = ch;
      out += ch;
      i++;
      while (i < n) {
        const c = source[i]!;
        out += c;
        if (c === "\\" && i + 1 < n) {
          out += source[i + 1]!;
          i += 2;
          continue;
        }
        i++;
        if (c === quote) break;
      }
      continue;
    }
    if (ch === "/" && next === "/") {
      while (i < n && source[i] !== "\n") i++;
      continue;
    }
    if (ch === "/" && next === "*") {
      i += 2;
      while (i < n && !(source[i] === "*" && source[i + 1] === "/")) i++;
      i += 2;
      continue;
    }
    out += ch;
    i++;
  }
  return out;
}

test("中英文语言资源键值完全对齐、无空值且插值变量一致", () => {
  const zhMap = flattenLocale(zhCN as Record<string, unknown>);
  const enMap = flattenLocale(enUS as Record<string, unknown>);

  const missingInEn = [...zhMap.keys()].filter((k) => !enMap.has(k));
  const extraInEn = [...enMap.keys()].filter((k) => !zhMap.has(k));

  assert.deepEqual(missingInEn, [], `en-US.json 缺失翻译键: ${missingInEn.join(", ")}`);
  assert.deepEqual(extraInEn, [], `en-US.json 存在多余翻译键: ${extraInEn.join(", ")}`);

  for (const [key, zhVal] of zhMap) {
    const enVal = enMap.get(key)!;
    if (Array.isArray(zhVal)) {
      assert.ok(Array.isArray(enVal), `类型不一致（期望数组）: ${key}`);
      assert.equal(enVal.length, zhVal.length, `数组长度不一致: ${key}`);
      for (let i = 0; i < zhVal.length; i++) {
        assert.ok(zhVal[i]!.trim().length > 0, `zh-CN 空文案: ${key}[${i}]`);
        assert.ok(enVal[i]!.trim().length > 0, `en-US 空文案: ${key}[${i}]`);
        assert.deepEqual(
          extractPlaceholders(enVal[i]!),
          extractPlaceholders(zhVal[i]!),
          `插值变量不匹配: ${key}[${i}]`,
        );
      }
    } else {
      assert.equal(typeof enVal, "string", `类型不一致（期望字符串）: ${key}`);
      assert.ok(zhVal.trim().length > 0, `zh-CN 空文案: ${key}`);
      assert.ok((enVal as string).trim().length > 0, `en-US 空文案: ${key}`);
      assert.deepEqual(
        extractPlaceholders(enVal as string),
        extractPlaceholders(zhVal),
        `插值变量不匹配: ${key}`,
      );
      // 英文翻译不应意外残留中文字符
      assert.ok(!/[\u4e00-\u9fff]/.test(enVal as string), `en-US.json 含残留中文字符: ${key} = ${enVal}`);
    }
  }
});

test("shared/error-codes.json 全部错误码在中英文资源中均有覆盖", () => {
  const contractCodes = Object.keys(errorCodesContract.codes);
  const zhCodes = zhCN.errors.codes as Record<string, string>;
  const enCodes = enUS.errors.codes as Record<string, string>;
  for (const code of contractCodes) {
    assert.ok(zhCodes[code], `zh-CN 缺失错误码翻译: ${code}`);
    assert.ok(enCodes[code], `en-US 缺失错误码翻译: ${code}`);
  }
});

test("源码静态检查：所有翻译键调用均有效（无无效翻译键）", () => {
  const zhMap = flattenLocale(zhCN as Record<string, unknown>);
  const files = listSourceFiles(SRC_DIR);
  const invalid: string[] = [];

  // 匹配 t("a.b") / tr("a.b") / i18n.t("a.b") / labelKey: "settings.xxx"
  const keyCallRe = /(?:\b(?:t|tr|i18n\.t|i18next\.t)\(\s*["']([a-zA-Z0-9_.-]+)["']|\blabelKey:\s*["']([a-zA-Z0-9_.-]+)["'])/g;

  for (const file of files) {
    const code = stripComments(fs.readFileSync(file, "utf8"));
    for (const match of code.matchAll(keyCallRe)) {
      const key = match[1] ?? match[2];
      if (!key) continue;
      if (!zhMap.has(key)) {
        invalid.push(`${path.relative(SRC_DIR, file)} -> ${key}`);
      }
    }
  }

  assert.deepEqual(invalid, [], `发现无效翻译键: ${invalid.join("; ")}`);
});

test("源码静态检查：UI 组件与页面无残留硬编码中文文案", () => {
  const uiFiles = [
    path.join(SRC_DIR, "App.tsx"),
    path.join(SRC_DIR, "format.ts"),
    path.join(SRC_DIR, "components", "TitleBar.tsx"),
    path.join(SRC_DIR, "components", "QueuePanel.tsx"),
    path.join(SRC_DIR, "components", "TranscriptCard.tsx"),
    path.join(SRC_DIR, "pages", "HomePage.tsx"),
    path.join(SRC_DIR, "pages", "HistoryPage.tsx"),
    path.join(SRC_DIR, "pages", "SettingsPage.tsx"),
  ];

  // 允许的极少数后端返回值匹配常量（非展示给用户的硬编码文案）
  const ALLOWED_BACKEND_SENTINELS = new Set(["组件均正常，无需修复"]);

  const offenders: string[] = [];
  for (const file of uiFiles) {
    const code = stripComments(fs.readFileSync(file, "utf8"));
    const lines = code.split(/\r?\n/);
    lines.forEach((line, idx) => {
      if (!/[\u4e00-\u9fff]/.test(line)) return;
      const sanitized = [...ALLOWED_BACKEND_SENTINELS].reduce(
        (acc, token) => acc.replaceAll(token, ""),
        line,
      );
      if (/[\u4e00-\u9fff]/.test(sanitized)) {
        offenders.push(`${path.relative(SRC_DIR, file)}:${idx + 1}: ${line.trim()}`);
      }
    });
  }

  assert.deepEqual(offenders, [], `发现残留硬编码中文:\n${offenders.join("\n")}`);
});

test("语言切换与回退：默认简体中文，切换英文即时更新，再切回中文还原", async () => {
  assert.equal(DEFAULT_LANGUAGE, "zh-CN");
  assert.equal(normalizeLanguage(undefined), "zh-CN");
  assert.equal(normalizeLanguage("fr-FR"), "zh-CN");
  assert.equal(normalizeLanguage("en"), "en-US");
  assert.equal(normalizeLanguage("en-US"), "en-US");

  await changeAppLanguage("zh-CN");
  assert.equal(getCurrentLanguage(), "zh-CN");
  assert.equal(i18n.t("nav.home"), "下载");
  assert.equal(formatEta(75), "1 分 15 秒");
  assert.equal(formatEta(3660), "1 小时 1 分");
  assert.equal(
    errText({ code: "NETWORK", message: "网络连接失败，请检查网络或代理" }),
    "网络连接失败，请检查网络或代理（NETWORK）",
  );

  // 切换到英文
  let persistedLang = "";
  let updatedTitle = "";
  await changeAppLanguage("en-US", {
    persistSetting: async (lang) => {
      persistedLang = lang;
    },
    setWindowTitle: async (title) => {
      updatedTitle = title;
    },
  });
  assert.equal(getCurrentLanguage(), "en-US");
  assert.equal(persistedLang, "en-US");
  assert.equal(updatedTitle, "OpenGrab - Video Downloader");
  assert.equal(i18n.t("nav.home"), "Download");
  assert.equal(i18n.t("settings.language"), "Language");
  assert.equal(formatEta(75), "1m 15s");
  assert.equal(formatEta(3660), "1h 1m");
  assert.equal(formatEta(9), "9s");

  // 英文下后端中文错误与任务错误均自动本地化，不混杂中文
  const enErr = errText({
    code: "BROWSER_COOKIE_UNAVAILABLE",
    message: "无法读取浏览器 Cookie：请先关闭该浏览器（运行时会锁定 Cookie 数据库）后重试",
  });
  assert.ok(!/[\u4e00-\u9fff]/.test(enErr), `英文模式下错误提示不应含中文: ${enErr}`);
  assert.match(enErr, /BROWSER_COOKIE_UNAVAILABLE/);

  const enTaskErr = formatTaskError("NEED_LOGIN", "该内容需要登录后才能访问");
  assert.ok(!/[\u4e00-\u9fff]/.test(enTaskErr), `英文模式下历史任务报错不应含中文: ${enTaskErr}`);
  assert.match(enTaskErr, /Login required/i);

  assert.equal(
    errTextMerged([
      ["Chrome", "Browser is running"],
      ["Edge", "Browser is running"],
    ]),
    "Chrome, Edge: Browser is running",
  );
  assert.equal(
    errTextMerged([
      ["Chrome", "Locked"],
      ["Edge", "Missing"],
    ]),
    "Chrome: Locked; Edge: Missing",
  );

  // 恢复默认简体中文，避免污染同进程其他测试
  await changeAppLanguage("zh-CN");
  assert.equal(getCurrentLanguage(), "zh-CN");
  assert.equal(i18n.t("nav.home"), "下载");
});

test("localStorage 语言偏好持久化与恢复", () => {
  const store = new Map<string, string>();
  const prevStorage = globalThis.localStorage;
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => {
        store.set(k, v);
      },
      removeItem: (k: string) => {
        store.delete(k);
      },
    },
  });
  try {
    assert.equal(readStoredLanguage(), null);
    writeStoredLanguage("en-US");
    assert.equal(store.get(LANGUAGE_STORAGE_KEY), "en-US");
    assert.equal(readStoredLanguage(), "en-US");

    store.set(LANGUAGE_STORAGE_KEY, "invalid-lang");
    assert.equal(readStoredLanguage(), null);
  } finally {
    Object.defineProperty(globalThis, "localStorage", {
      configurable: true,
      value: prevStorage,
    });
  }
});
