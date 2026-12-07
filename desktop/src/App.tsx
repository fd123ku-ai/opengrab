import { useEffect, useRef, useState } from "react";
import { S } from "./strings";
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
  const [page, setPage] = useState<Page>("home");
  const [agreed, setAgreed] = useState<boolean>(() => localStorage.getItem("disclaimer_agreed") === "1");

  useEffect(() => {
    startEventBridge();
    startTranscriptEventBridge();
  }, []);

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
                <span>{S.nav[p]}</span>
              </button>
            ))}
          </nav>
          <div className="sidebar-foot">{`v${__APP_VERSION__} · 开源软件`}</div>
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
  // 初次挂载聚焦确认按钮；Tab 循环限制在弹窗内（免责声明必须显式确认）
  const agreeRef = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    agreeRef.current?.focus();
  }, []);
  const trapTab = (e: React.KeyboardEvent): void => {
    if (e.key !== "Tab") return;
    const focusables = e.currentTarget.querySelectorAll<HTMLElement>("button, input, [tabindex]:not([tabindex='-1'])");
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
  return (
    <div className="modal-mask" role="dialog" aria-modal="true" aria-label={S.disclaimer.title} onKeyDown={trapTab}>
      <div className="modal">
        <h2>{S.disclaimer.title}</h2>
        <ul>
          {S.disclaimer.body.map((line, i) => (
            <li key={i}>{line}</li>
          ))}
        </ul>
        <button ref={agreeRef} className="primary" onClick={onAgree}>{S.disclaimer.agree}</button>
      </div>
    </div>
  );
}
