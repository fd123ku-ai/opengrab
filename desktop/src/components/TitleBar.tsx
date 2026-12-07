import { useEffect, useState } from "react";
import { isTauri, windowApi } from "../api";
import { S } from "../strings";
import { IconPlay, IconWinClose, IconWinMaximize, IconWinMinimize, IconWinRestore } from "../icons";

/**
 * 自绘标题栏（窗口 decorations 关闭）。
 * 拖拽与双击最大化由 Tauri 的 data-tauri-drag-region 处理（窗口按钮不在该区域上）。
 */
export function TitleBar(): React.ReactElement {
  const [maximized, setMaximized] = useState(false);

  useEffect(() => {
    if (!isTauri) return;
    let alive = true;
    let unlisten: (() => void) | undefined;
    void (async () => {
      const sync = async (): Promise<void> => {
        const m = await windowApi.isMaximized();
        if (alive) setMaximized(m);
      };
      await sync();
      const off = await windowApi.onResized(() => void sync());
      if (alive) unlisten = off;
      else off();
    })();
    return () => {
      alive = false;
      unlisten?.();
    };
  }, []);

  return (
    <header className="titlebar" data-tauri-drag-region>
      <div className="titlebar-brand">
        <span className="titlebar-mark" aria-hidden>
          <IconPlay size={11} />
        </span>
        <span className="titlebar-name">{S.appName}</span>
      </div>

      <div className="titlebar-controls">
        <button
          type="button"
          className="win-btn"
          title={S.window.minimize}
          aria-label={S.window.minimize}
          onClick={() => void windowApi.minimize()}
        >
          <IconWinMinimize />
        </button>
        <button
          type="button"
          className="win-btn"
          title={maximized ? S.window.restore : S.window.maximize}
          aria-label={maximized ? S.window.restore : S.window.maximize}
          onClick={() => void windowApi.toggleMaximize()}
        >
          {maximized ? <IconWinRestore /> : <IconWinMaximize />}
        </button>
        <button
          type="button"
          className="win-btn win-btn-close"
          title={S.window.close}
          aria-label={S.window.close}
          onClick={() => void windowApi.close()}
        >
          <IconWinClose />
        </button>
      </div>
    </header>
  );
}
