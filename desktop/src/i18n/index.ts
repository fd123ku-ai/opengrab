/**
 * 国际化核心模块（i18next + react-i18next）。
 *
 * - 支持语言：简体中文（zh-CN，默认）、English（en-US）；后续扩展只需新增 locale JSON 并注册。
 * - 持久化：localStorage（首帧同步读取，避免闪烁）+ 后端 SQLite settings 表（`language` 键）。
 * - 无浏览器环境（Node 单测）下自动退化为内存态，安全可测。
 */
import i18next from "i18next";
import { initReactI18next } from "react-i18next";
import zhCN from "./locales/zh-CN.json" with { type: "json" };
import enUS from "./locales/en-US.json" with { type: "json" };

export type SupportedLanguage = "zh-CN" | "en-US";

export const DEFAULT_LANGUAGE: SupportedLanguage = "zh-CN";
export const LANGUAGE_STORAGE_KEY = "opengrab_language";

/** 语言选项列表（展示名使用对应语言自称，便于任意语言环境下识别） */
export const LANGUAGE_OPTIONS: ReadonlyArray<{ code: SupportedLanguage; label: string }> = [
  { code: "zh-CN", label: "简体中文" },
  { code: "en-US", label: "English" },
];

export const resources = {
  "zh-CN": { translation: zhCN },
  "en-US": { translation: enUS },
} as const;

export function isSupportedLanguage(value: unknown): value is SupportedLanguage {
  return value === "zh-CN" || value === "en-US";
}

/** 规范化任意语言值；非法/空值回退默认语言（简体中文） */
export function normalizeLanguage(value: unknown): SupportedLanguage {
  if (isSupportedLanguage(value)) return value;
  if (typeof value === "string") {
    const lower = value.trim().toLowerCase();
    if (lower === "zh" || lower === "zh-cn" || lower === "zh-hans") return "zh-CN";
    if (lower === "en" || lower === "en-us" || lower === "en-gb") return "en-US";
  }
  return DEFAULT_LANGUAGE;
}

/** 从 localStorage 读取已保存语言（仅当存在合法值时返回，否则返回 null） */
export function readStoredLanguage(): SupportedLanguage | null {
  try {
    if (typeof localStorage === "undefined") return null;
    const raw = localStorage.getItem(LANGUAGE_STORAGE_KEY);
    return isSupportedLanguage(raw) ? raw : null;
  } catch {
    return null;
  }
}

export function writeStoredLanguage(lang: SupportedLanguage): void {
  try {
    if (typeof localStorage !== "undefined") {
      localStorage.setItem(LANGUAGE_STORAGE_KEY, lang);
    }
  } catch {
    /* 无 storage 权限时忽略，仍由后端设置兜底 */
  }
}

/** 同步 HTML lang 属性与页面标题 */
export function applyDocumentLanguage(lang: SupportedLanguage): void {
  if (typeof document === "undefined") return;
  document.documentElement.lang = lang;
  const title = i18next.t("app.windowTitle", { lng: lang });
  if (title) document.title = title;
}

const initialLanguage: SupportedLanguage = readStoredLanguage() ?? DEFAULT_LANGUAGE;

void i18next.use(initReactI18next).init({
  resources,
  lng: initialLanguage,
  fallbackLng: DEFAULT_LANGUAGE,
  supportedLngs: ["zh-CN", "en-US"],
  interpolation: {
    escapeValue: false,
  },
  returnNull: false,
});

applyDocumentLanguage(initialLanguage);

export const i18n = i18next;

/** 获取当前生效的规范化语言代码 */
export function getCurrentLanguage(): SupportedLanguage {
  return normalizeLanguage(i18next.resolvedLanguage ?? i18next.language);
}

export interface ChangeLanguageCallbacks {
  persistSetting?: (lang: SupportedLanguage) => Promise<void>;
  setWindowTitle?: (title: string) => Promise<void>;
}

/**
 * 切换应用语言：
 * 1) 立即切换 i18next（触发全站 React 组件无刷新重渲染）；
 * 2) 同步 HTML lang、页面标题与原生窗口标题；
 * 3) 写入 localStorage 并异步持久化到后端设置。
 */
export async function changeAppLanguage(
  lang: SupportedLanguage,
  callbacks?: ChangeLanguageCallbacks,
): Promise<void> {
  const next = normalizeLanguage(lang);
  await i18next.changeLanguage(next);
  writeStoredLanguage(next);
  applyDocumentLanguage(next);
  if (callbacks?.setWindowTitle) {
    void callbacks.setWindowTitle(i18next.t("app.windowTitle", { lng: next })).catch(() => {});
  }
  if (callbacks?.persistSetting) {
    await callbacks.persistSetting(next);
  }
}
