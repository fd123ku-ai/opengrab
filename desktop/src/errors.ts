/**
 * 错误载荷格式化与双语本地化。
 *
 * Tauri 命令返回 Err 时，前端收到的 rejection 是 Rust 错误的序列化值：
 * 本项目 AppError 序列化为 `{ code, message }` 对象（raw 原始报错不出后端）。
 * 直接 `String(e)` 会得到 "[object Object]"（真实 bug 反馈）。
 */
import { getCurrentLanguage, i18n } from "./i18n/index.ts";

/** 与 shared/error-codes.json 保持一致的已知契约错误码 */
const KNOWN_ERROR_CODES = new Set([
  "NETWORK",
  "NEED_LOGIN",
  "FORBIDDEN",
  "GEO_RESTRICTED",
  "UNSUPPORTED",
  "UNAVAILABLE",
  "FORMAT_UNAVAILABLE",
  "ENGINE_OUTDATED",
  "ENGINE_BROKEN",
  "DISK",
  "CANCELED",
  "BROWSER_COOKIE_UNAVAILABLE",
  "TRANSCRIPT_UNAVAILABLE",
  "ASR_ENGINE_BROKEN",
  "ASR_MODEL_MISSING",
  "ASR_FAILED",
  "UNKNOWN",
]);

type DetailKey =
  | "browserDpapi"
  | "browserLocked"
  | "browserExportFailed"
  | "browserNoSiteCookies"
  | "invalidCookiesTxt"
  | "noUrlFound"
  | "onlyHttpS"
  | "shortLinkExpandFailed"
  | "fileNotFound"
  | "localFileNotFound"
  | "noRollbackBackup"
  | "cannotResumeState"
  | "transcriptTooLarge"
  | "saveDirEmpty"
  | "saveDirUnavailable"
  | "invalidProxy";

/** 后端细粒度中文报错 → 本地化详情键（非中文环境下优先保留细粒度语义） */
const DETAIL_MATCHERS: ReadonlyArray<{ pattern: RegExp; key: DetailKey }> = [
  { pattern: /Chrome\/Edge 127\+/, key: "browserDpapi" },
  { pattern: /锁定 Cookie 数据库/, key: "browserLocked" },
  { pattern: /浏览器 Cookie 导出失败/, key: "browserExportFailed" },
  { pattern: /该浏览器中没有找到此站点的 Cookie/, key: "browserNoSiteCookies" },
  { pattern: /不是有效的 cookies\.txt/, key: "invalidCookiesTxt" },
  { pattern: /未在输入中找到链接/, key: "noUrlFound" },
  { pattern: /仅支持 http\(s\) 链接/, key: "onlyHttpS" },
  { pattern: /短链展开失败/, key: "shortLinkExpandFailed" },
  { pattern: /所选视频文件不存在/, key: "localFileNotFound" },
  { pattern: /文件不存在或已被移动/, key: "fileNotFound" },
  { pattern: /没有可回滚的备份版本/, key: "noRollbackBackup" },
  { pattern: /任务当前状态不可继续/, key: "cannotResumeState" },
  { pattern: /文案过长/, key: "transcriptTooLarge" },
  { pattern: /未设置保存目录/, key: "saveDirEmpty" },
  { pattern: /保存目录不可用/, key: "saveDirUnavailable" },
  { pattern: /代理配置无效/, key: "invalidProxy" },
];

const HAS_CJK = /[\u4e00-\u9fff]/;

function translateCode(code: string): string | null {
  if (!KNOWN_ERROR_CODES.has(code)) return null;
  return i18n.t(`errors.codes.${code}` as "errors.codes.UNKNOWN");
}

/** 将后端错误码与消息本地化为当前界面语言 */
export function localizeErrorMessage(code: string | null, message: string | null): string | null {
  const lang = getCurrentLanguage();
  if (lang === "zh-CN") {
    if (message) return message;
    if (code) return translateCode(code);
    return null;
  }

  // 非中文语言：优先匹配细粒度后端报错，其次按契约错误码映射，避免混杂中文
  if (message) {
    for (const { pattern, key } of DETAIL_MATCHERS) {
      if (pattern.test(message)) {
        return i18n.t(`errors.details.${key}` as "errors.details.browserDpapi");
      }
    }
    if (!HAS_CJK.test(message)) {
      return message;
    }
  }
  if (code && code !== "UNKNOWN") {
    const mapped = translateCode(code);
    if (mapped) return mapped;
  }
  if (code === "UNKNOWN" || (message && HAS_CJK.test(message))) {
    return i18n.t("errors.codes.UNKNOWN");
  }
  return message ?? (code ? translateCode(code) : null);
}

/** 把任务记录或事件里的 (code, message) 格式化为当前语言可读文案 */
export function formatTaskError(
  code: string | null | undefined,
  message: string | null | undefined,
  fallback = "",
): string {
  const localized = localizeErrorMessage(code ?? null, message ?? null);
  return localized || code || fallback;
}

/** 把任意错误载荷转成可读文本；已知 {code,message} 结构优先取本地化 message */
export function errText(e: unknown): string {
  if (typeof e === "string") {
    return localizeErrorMessage(null, e) ?? e;
  }
  if (e instanceof Error) {
    const raw = e.message || String(e);
    return localizeErrorMessage(null, raw) ?? raw;
  }
  if (e && typeof e === "object") {
    const obj = e as Record<string, unknown>;
    const message = typeof obj["message"] === "string" ? obj["message"] : null;
    const code = typeof obj["code"] === "string" ? obj["code"] : null;
    if (message && code) {
      const localized = localizeErrorMessage(code, message) ?? message;
      return i18n.t("errors.withCode", { message: localized, code });
    }
    if (message) return localizeErrorMessage(null, message) ?? message;
    if (code) return code;
    try {
      return JSON.stringify(e);
    } catch {
      return i18n.t("errors.unknown");
    }
  }
  return String(e);
}

/** 多浏览器尝试失败时的聚合文案：若各浏览器错误一致则合并展示 */
export function errTextMerged(failures: Array<[label: string, message: string]>): string {
  if (failures.length === 0) return "";
  const listSep = i18n.t("errors.listSep");
  const pairSep = i18n.t("errors.pairSep");
  const labels = failures.map(([l]) => l).join(listSep);
  const unique = new Set(failures.map(([, m]) => m));
  if (unique.size === 1) {
    return i18n.t("errors.labelValue", { label: labels, value: failures[0]?.[1] ?? "" });
  }
  return failures
    .map(([l, m]) => i18n.t("errors.labelValue", { label: l, value: m }))
    .join(pairSep);
}
