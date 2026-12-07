import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, windowApi } from "./api";
import {
  changeAppLanguage,
  getCurrentLanguage,
  isSupportedLanguage,
  LANGUAGE_OPTIONS,
  readStoredLanguage,
  type SupportedLanguage,
} from "./i18n";
import { HomePage } from "./pages/HomePage";
import { HistoryPage } from "./pages/HistoryPage";
import { SettingsPage } from "./pages/SettingsPage";
import { startEventBridge } from "./live";
import { startTranscriptEventBridge } from "./transcript-live";
import { TitleBar } from "./components/TitleBar";
import { IconClock, IconDownload, IconSettings, type IconProps } from "./icons";

type Page = "home" | "history" | "settings";

/** 侧栏导航顺序与图标（顺序即界面顺序）；任务队列只出现在下载页底部（HomePage 内） */
const NAV: ReadonlyArray<{ page: Page; Icon: (props: IconProps) => React.ReactElement }> = [
  { page: "home", Icon: IconDownload },
  { page: "history", Icon: IconClock },
  { page: "settings", Icon: IconSettings },
];

export function App(): React.ReactElement {
  const { t, i18n } = useTranslation();
  const [page, setPage] = useState<Page>("home");
  const [agreed, setAgreed] = useState<boolean>(() => localStorage.getItem("disclaimer_agreed") === "1");

  useEffect(() => {
    startEventBridge();
    startTranscriptEventBridge();
  }, []);

  // 启动时与后端 SQLite 的 language 设置同步，并更新原生窗口标题
  useEffect(() => {
    void windowApi.setTitle(t("app.windowTitle")).catch(() => {});
    void api
      .getSettings()
      .then((rows) => {
        const backendLang = rows.find(([k]) => k === "language")?.[1];
        if (isSupportedLanguage(backendLang)) {
          if (backendLang !== getCurrentLanguage()) {
            void changeAppLanguage(backendLang, { setWindowTitle: windowApi.setTitle });
          }
          return;
        }
        const stored = readStoredLanguage();
        if (stored) {
          void api.setSetting("language", stored).catch(() => {});
        }
      })
      .catch(() => {
        /* 设置读取失败时沿用 localStorage / 默认简体中文 */
      });
  }, []);

  // 每次语言变化同步窗口标题
  useEffect(() => {
    void windowApi.setTitle(t("app.windowTitle")).catch(() => {});
  }, [i18n.resolvedLanguage, t]);

  return (
    <div className="app">
      <TitleBar />
      <div className="app-body">
        <aside className="sidebar">
          {/* 品牌只在标题栏出现一次，侧栏顶部留白 */}
          <nav>
            {NAV.map(({ page: p, Icon }) => (
              <button
                key={p}
                type="button"
                className={`nav-item ${page === p ? "active" : ""}`}
                aria-current={page === p ? "page" : undefined}
                onClick={() => setPage(p)}
              >
                <Icon size={17} />
                <span>{t(`nav.${p}`)}</span>
              </button>
            ))}
          </nav>
          <div className="sidebar-foot">{t("app.sidebarFoot", { version: __APP_VERSION__ })}</div>
        </aside>
        <main className="content">
          {page === "home" && <HomePage />}
          {page === "history" && <HistoryPage />}
          {page === "settings" && <SettingsPage />}
        </main>
      </div>
      {!agreed && <DisclaimerModal onAgree={() => { localStorage.setItem("disclaimer_agreed", "1"); setAgreed(true); }} />}
    </div>
  );
}

function DisclaimerModal({ onAgree }: { onAgree: () => void }): React.ReactElement {
  const { t } = useTranslation();
  const currentLang = getCurrentLanguage();
  // 初次挂载聚焦确认按钮；Tab 循环限制在弹窗内（免责声明必须显式确认）
  const agreeRef = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    agreeRef.current?.focus();
  }, []);

  const switchLang = (lang: SupportedLanguage): void => {
    void changeAppLanguage(lang, {
      setWindowTitle: windowApi.setTitle,
      persistSetting: (next) => api.setSetting("language", next).catch(() => {}),
    });
  };

  const trapTab = (e: React.KeyboardEvent): void => {
    if (e.key !== "Tab") return;
    const focusables = e.currentTarget.querySelectorAll<HTMLElement>("button, input, select, [tabindex]:not([tabindex='-1'])");
    if (focusables.length === 0) return;
    const first = focusables[0]!;
    const last = focusables[focusables.length - 1]!;
    if (e.shiftKey && document.activeElement === first) {
      e.preventDefault();
      last.focus();
    } else if (!e.shiftKey && document.activeElement === last) {
      e.preventDefault();
      first.focus();
    }
  };

  const bodyLines = t("disclaimer.body", { returnObjects: true }) as string[];

  return (
    <div className="modal-mask" role="dialog" aria-modal="true" aria-label={t("disclaimer.title")} onKeyDown={trapTab}>
      <div className="modal">
        <div className="modal-head">
          <h2>{t("disclaimer.title")}</h2>
          <div className="modal-lang-switch" role="group" aria-label={t("settings.language")}>
            {LANGUAGE_OPTIONS.map((opt) => (
              <button
                key={opt.code}
                type="button"
                className={`lang-pill ${currentLang === opt.code ? "active" : ""}`}
                aria-pressed={currentLang === opt.code}
                onClick={() => switchLang(opt.code)}
              >
                {opt.label}
              </button>
            ))}
          </div>
        </div>
        <ul>
          {bodyLines.map((line, i) => (
            <li key={i}>{line}</li>
          ))}
        </ul>
        <button ref={agreeRef} className="primary" onClick={onAgree}>{t("disclaimer.agree")}</button>
      </div>
    </div>
  );
}
