import { useCallback, useEffect, useState } from "react";
import { api } from "../api";
import { S } from "../strings";
import { errText, errTextMerged } from "../errors";
import type { SelfCheckReport, UpdateCheck } from "../types";

const SITE_KEYS: Array<{ key: string; label: string }> = [
  { key: "bilibili", label: S.settings.cookieBilibili },
  { key: "douyin", label: S.settings.cookieDouyin },
  { key: "youtube", label: S.settings.cookieYoutube },
];

export function SettingsPage(): React.ReactElement {
  const [settings, setSettings] = useState<Array<[string, string]>>([]);
  const [saved, setSaved] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [report, setReport] = useState<SelfCheckReport | null>(null);
  const [checking, setChecking] = useState(false);
  const [repairing, setRepairing] = useState(false);
  const [cookies, setCookies] = useState<Array<[string, boolean]>>([]);
  const [browsers, setBrowsers] = useState<Array<[string, string]>>([]);
  const [importingSite, setImportingSite] = useState<string | null>(null);
  const [importMsg, setImportMsg] = useState<Record<string, string>>({});
  const [update, setUpdate] = useState<UpdateCheck | null>(null);
  const [updating, setUpdating] = useState(false);
  // 更新区提示：成功与失败分开渲染（失败用错误样式，不伪装成成功）
  const [updateMsg, setUpdateMsg] = useState<string | null>(null);
  const [updateErr, setUpdateErr] = useState<string | null>(null);

  useEffect(() => {
    void api.getSettings().then(setSettings).catch(() => {}); // 保持空态：输入框保持禁用
    void api.cookieStatus().then(setCookies).catch(() => {});
    void api.detectBrowsers().then(setBrowsers).catch(() => setBrowsers([]));
  }, []);

  const get = (key: string): string => settings.find(([k]) => k === key)?.[1] ?? "";

  const set = (key: string, value: string): void => {
    setSettings((prev) => {
      const next = prev.filter(([k]) => k !== key);
      next.push([key, value]);
      return next;
    });
  };

  const loaded = settings.length > 0;

  const saveAll = useCallback(async () => {
    try {
      for (const [k, v] of settings) {
        await api.setSetting(k, v);
      }
      setSaveError(null);
      setSaved(true);
      setTimeout(() => setSaved(false), 1500);
    } catch (e) {
      setSaveError(errText(e)); // 保存失败必须可见（部分键可能已写入，用户需要重试）
    }
  }, [settings]);

  const runCheck = useCallback(async () => {
    setChecking(true);
    try {
      setReport(await api.engineSelfcheck());
      setUpdateErr(null);
    } catch (e) {
      setUpdateErr(errText(e));
    } finally {
      setChecking(false);
    }
  }, []);

  const runRepair = useCallback(async () => {
    setRepairing(true);
    try {
      setReport(await api.engineRepair());
      setUpdateErr(null);
    } catch (e) {
      setUpdateErr(errText(e));
    } finally {
      setRepairing(false);
    }
  }, []);

  const hasCookie = (site: string): boolean => cookies.find(([s]) => s === site)?.[1] ?? false;

  const importCookies = useCallback(async (site: string) => {
    // 文件选择：不引入插件，用 HTML input（Tauri WebView 支持且最小权限）
    const input = document.createElement("input");
    input.type = "file";
    input.accept = ".txt";
    input.onchange = async () => {
      const file = input.files?.[0];
      if (!file) return;
      // 读取、落盘、导入、状态刷新任一步失败都要给用户可见反馈
      try {
        const content = await file.text();
        // 临时落盘由前端直接传内容不安全；改走临时文件命令不可行——
        // v1 简化：把内容写入临时文件再传路径（cookies 不进日志）
        const tmpPath = await writeFileTemp(content);
        await api.importCookies(site, tmpPath);
        setImportMsg((m) => ({ ...m, [site]: S.settings.cookieImported }));
        setCookies(await api.cookieStatus());
      } catch (e) {
        setImportMsg((m) => ({ ...m, [site]: errText(e) }));
      }
    };
    input.click();
  }, []);

  const generateDouyin = useCallback(async () => {
    try {
      await api.generateDouyinGuestCookies();
      setCookies(await api.cookieStatus());
    } catch (e) {
      setImportMsg((m) => ({ ...m, douyin: errText(e) }));
    }
  }, []);

  const removeCookies = useCallback(async (site: string) => {
    try {
      await api.deleteCookies(site);
      setCookies(await api.cookieStatus());
    } catch (e) {
      setImportMsg((m) => ({ ...m, [site]: errText(e) }));
    }
  }, []);

  // 一键从浏览器导入：自动挑选浏览器（按优先级），失败后依次尝试其余已安装浏览器
  const importFromBrowser = useCallback(
    async (site: string) => {
      if (browsers.length === 0) {
        setImportMsg((m) => ({ ...m, [site]: S.settings.noBrowserFound }));
        return;
      }
      const order = ["chrome", "edge", "firefox", "brave", "vivaldi", "opera", "chromium"];
      const candidates = [...browsers].sort(
        (a, b) => order.indexOf(a[0]) - order.indexOf(b[0]),
      );
      setImportingSite(site);
      setImportMsg((m) => ({ ...m, [site]: "" }));
      const failures: Array<[string, string]> = [];
      let ok = false;
      for (const [id, label] of candidates) {
        try {
          const msg = await api.cookiesImportFromBrowser(site, id);
          setImportMsg((m) => ({ ...m, [site]: `${label}：${msg}` }));
          ok = true;
          break;
        } catch (e) {
          failures.push([label, errText(e)]);
        }
      }
      if (!ok) {
        setImportMsg((m) => ({ ...m, [site]: errTextMerged(failures) }));
      }
      setCookies(await api.cookieStatus().catch(() => cookies));
      setImportingSite(null);
    },
    [browsers, cookies],
  );

  const checkUpdate = useCallback(async () => {
    setUpdating(true);
    setUpdateMsg(null);
    setUpdateErr(null);
    try {
      setUpdate(await api.engineCheckUpdate());
    } catch (e) {
      setUpdateErr(errText(e));
    } finally {
      setUpdating(false);
    }
  }, []);

  const applyUpdate = useCallback(async () => {
    setUpdating(true);
    setUpdateMsg(null);
    setUpdateErr(null);
    try {
      const v = await api.engineUpdate();
      setUpdateMsg(`${S.settings.engineUpdated} ${v}${S.settings.engineRestartNote}`);
    } catch (e) {
      setUpdateErr(errText(e));
    } finally {
      setUpdating(false);
    }
  }, []);

  const rollback = useCallback(async () => {
    setUpdating(true);
    setUpdateErr(null);
    try {
      setUpdateMsg(await api.engineRollback());
    } catch (e) {
      setUpdateErr(errText(e));
    } finally {
      setUpdating(false);
    }
  }, []);

  const exportLogs = useCallback(async () => {
    try {
      const p = await api.exportLogs();
      setUpdateMsg(`${S.settings.logsExported} ${p}`);
      setUpdateErr(null);
    } catch (e) {
      setUpdateErr(errText(e));
    }
  }, []);

  return (
    <div className="page narrow">
      <h1>{S.settings.title}</h1>

      <section className="card">
        <h3>{S.settings.saveDir}</h3>
        <input className="wide" value={get("save_dir")} disabled={!loaded} onChange={(e) => set("save_dir", e.target.value)} />
        <p className="muted">{S.settings.saveDirHint}</p>

        <h3>{S.settings.proxy}</h3>
        <input className="wide" value={get("proxy")} disabled={!loaded} placeholder="http://127.0.0.1:7890" onChange={(e) => set("proxy", e.target.value)} />
        <p className="muted">{S.settings.proxyHint}</p>

        <h3>{S.settings.limitRate}</h3>
        <input className="wide" value={get("limit_rate")} disabled={!loaded} placeholder="5M" onChange={(e) => set("limit_rate", e.target.value)} />
        <p className="muted">{S.settings.limitRateHint}</p>

        <h3>{S.settings.audioFormat}</h3>
        <select value={get("audio_format") || "m4a"} disabled={!loaded} onChange={(e) => set("audio_format", e.target.value)}>
          <option value="m4a">M4A</option>
          <option value="mp3">MP3</option>
        </select>

        <h3>{S.settings.clipboardDetect}</h3>
        <label className="check-row">
          <input
            type="checkbox"
            checked={get("clipboard_detect") !== "0"}
            disabled={!loaded}
            onChange={(e) => set("clipboard_detect", e.target.checked ? "1" : "0")}
          />
          <span>{S.settings.clipboardDetectOn}</span>
        </label>
        <p className="muted">{S.settings.clipboardDetectHint}</p>


        <div className="action-row">
          <button className="primary" disabled={!loaded} onClick={() => void saveAll()}>
            {saved ? S.settings.saved : S.settings.save}
          </button>
        </div>
        {saveError && <div className="error-box">{saveError}</div>}
      </section>

      <section className="card">
        <h3>{S.settings.engine}</h3>
        <div className="action-row">
          <button className="primary" onClick={() => void runCheck()} disabled={checking || repairing}>
            {checking ? S.settings.selfCheckRunning : S.settings.selfCheck}
          </button>
          <button
            className="primary"
            disabled={checking || repairing}
            onClick={() => void runRepair()}
            title={S.settings.repairHint}
          >
            {repairing ? S.settings.repairing : S.settings.repair}
          </button>
          <button onClick={() => void checkUpdate()} disabled={updating}>{S.settings.engineUpdate}</button>
          {update?.has_update && (
            <button className="primary" onClick={() => void applyUpdate()} disabled={updating}>
              {updating ? S.settings.engineUpdating : S.settings.engineApplyUpdate}
            </button>
          )}
          <button onClick={() => void rollback()} disabled={updating}>{S.settings.engineRollback}</button>
          <button onClick={() => void exportLogs()}>{S.settings.exportLogs}</button>
        </div>
        {update && (
          <p className="muted">
            当前：{update.current_version ?? "未安装"} · 最新：{update.latest_version}
            {!update.has_update && update.latest_version !== "unknown" ? `（${S.settings.engineUpToDate}）` : ""}
          </p>
        )}
        {updateErr && <div className="error-box">{updateErr}</div>}
        {updateMsg && <div className="ok-box">{updateMsg}</div>}
        {report && (
          <div className={`selfcheck ${report.ytdlp_ok && report.ffmpeg_ok ? "ok" : "bad"}`}>
            <p>{report.message}</p>
            <p className="muted">
              yt-dlp: {report.ytdlp_version ?? "不可用"} · FFmpeg: {report.ffmpeg_ok ? "可用" : "缺失"}
            </p>
          </div>
        )}
      </section>

      <section className="card">
        <h3>{S.settings.cookies}</h3>
        <p className="muted">{S.settings.cookiePrivacy}</p>
        <p className="muted">{S.settings.importFromBrowserHint}</p>
        {SITE_KEYS.map(({ key, label }) => (
          <div className="cookie-row" key={key}>
            <span className="cookie-name">{label}</span>
            <span className={hasCookie(key) ? "ok-text" : "muted"}>
              {hasCookie(key) ? S.settings.cookieConfigured : S.settings.cookieMissing}
            </span>
            <button
              className="primary"
              disabled={importingSite !== null}
              onClick={() => void importFromBrowser(key)}
            >
              {importingSite === key ? S.settings.importing : S.settings.importFromBrowser}
            </button>
            {key === "douyin" && (
              <button onClick={() => void generateDouyin()}>{S.settings.cookieGuestDouyin}</button>
            )}
            <button onClick={() => void importCookies(key)}>{S.settings.cookieImport}</button>
            {hasCookie(key) && (
              <button className="danger" onClick={() => void removeCookies(key)}>{S.settings.cookieDelete}</button>
            )}
            {importMsg[key] && <span className="cookie-import-msg">{importMsg[key]}</span>}
          </div>
        ))}
      </section>
    </div>
  );
}

/** 把导入的 cookies 内容写入临时文件（内容不落日志；后端读取后加密存储） */
async function writeFileTemp(content: string): Promise<string> {
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<string>("write_temp_file", { content });
}
