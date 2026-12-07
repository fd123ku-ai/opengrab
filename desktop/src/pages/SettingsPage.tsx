import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import { api, windowApi } from "../api";
import { errText, errTextMerged } from "../errors";
import {
  changeAppLanguage,
  getCurrentLanguage,
  LANGUAGE_OPTIONS,
  type SupportedLanguage,
} from "../i18n";
import type { SelfCheckReport, UpdateCheck } from "../types";

type CookieSite = "bilibili" | "douyin" | "youtube";

const SITE_KEYS: ReadonlyArray<{ key: CookieSite; labelKey: "settings.cookieBilibili" | "settings.cookieDouyin" | "settings.cookieYoutube" }> = [
  { key: "bilibili", labelKey: "settings.cookieBilibili" },
  { key: "douyin", labelKey: "settings.cookieDouyin" },
  { key: "youtube", labelKey: "settings.cookieYoutube" },
];

type ReportState = {
  kind: "selfcheck" | "repair";
  data: SelfCheckReport;
};

type UpdateBanner =
  | { kind: "updated"; version: string }
  | { kind: "rolledBack"; file: string }
  | { kind: "logsExported"; path: string };

type CookieFeedback =
  | { kind: "imported" }
  | { kind: "noBrowser" }
  | { kind: "browserOk"; browser: string; count: number | null; raw: string }
  | { kind: "browserErr"; failures: Array<[string, unknown]> }
  | { kind: "error"; err: unknown };

export function SettingsPage(): React.ReactElement {
  const { t } = useTranslation();
  const currentLang = getCurrentLanguage();
  const [settings, setSettings] = useState<Array<[string, string]>>([]);
  const [saved, setSaved] = useState(false);
  const [saveError, setSaveError] = useState<unknown>(null);
  const [report, setReport] = useState<ReportState | null>(null);
  const [checking, setChecking] = useState(false);
  const [repairing, setRepairing] = useState(false);
  const [cookies, setCookies] = useState<Array<[string, boolean]>>([]);
  const [browsers, setBrowsers] = useState<Array<[string, string]>>([]);
  const [importingSite, setImportingSite] = useState<string | null>(null);
  const [importMsg, setImportMsg] = useState<Record<string, CookieFeedback | null>>({});
  const [update, setUpdate] = useState<UpdateCheck | null>(null);
  const [updating, setUpdating] = useState(false);
  // 更新区提示：成功与失败分开渲染（失败用错误样式，不伪装成成功）
  const [updateMsg, setUpdateMsg] = useState<UpdateBanner | null>(null);
  const [updateErr, setUpdateErr] = useState<unknown>(null);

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

  /** 语言切换：立即生效并立即持久化，不依赖底部「保存」按钮 */
  const handleLanguageChange = useCallback(
    async (nextLang: SupportedLanguage) => {
      set("language", nextLang);
      try {
        await changeAppLanguage(nextLang, {
          setWindowTitle: windowApi.setTitle,
          persistSetting: (lang) => api.setSetting("language", lang),
        });
        setSaveError(null);
      } catch (e) {
        setSaveError(e);
      }
    },
    [],
  );

  const saveAll = useCallback(async () => {
    try {
      for (const [k, v] of settings) {
        await api.setSetting(k, v);
      }
      setSaveError(null);
      setSaved(true);
      setTimeout(() => setSaved(false), 1500);
    } catch (e) {
      setSaveError(e); // 保存失败必须可见（部分键可能已写入，用户需要重试）
    }
  }, [settings]);

  const runCheck = useCallback(async () => {
    setChecking(true);
    try {
      setReport({ kind: "selfcheck", data: await api.engineSelfcheck() });
      setUpdateErr(null);
    } catch (e) {
      setUpdateErr(e);
    } finally {
      setChecking(false);
    }
  }, []);

  const runRepair = useCallback(async () => {
    setRepairing(true);
    try {
      setReport({ kind: "repair", data: await api.engineRepair() });
      setUpdateErr(null);
    } catch (e) {
      setUpdateErr(e);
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
        setImportMsg((m) => ({ ...m, [site]: { kind: "imported" } }));
        setCookies(await api.cookieStatus());
      } catch (e) {
        setImportMsg((m) => ({ ...m, [site]: { kind: "error", err: e } }));
      }
    };
    input.click();
  }, []);

  const generateDouyin = useCallback(async () => {
    try {
      await api.generateDouyinGuestCookies();
      setCookies(await api.cookieStatus());
    } catch (e) {
      setImportMsg((m) => ({ ...m, douyin: { kind: "error", err: e } }));
    }
  }, []);

  const removeCookies = useCallback(async (site: string) => {
    try {
      await api.deleteCookies(site);
      setCookies(await api.cookieStatus());
    } catch (e) {
      setImportMsg((m) => ({ ...m, [site]: { kind: "error", err: e } }));
    }
  }, []);

  // 一键从浏览器导入：自动挑选浏览器（按优先级），失败后依次尝试其余已安装浏览器
  const importFromBrowser = useCallback(
    async (site: string) => {
      if (browsers.length === 0) {
        setImportMsg((m) => ({ ...m, [site]: { kind: "noBrowser" } }));
        return;
      }
      const order = ["chrome", "edge", "firefox", "brave", "vivaldi", "opera", "chromium"];
      const candidates = [...browsers].sort(
        (a, b) => order.indexOf(a[0]) - order.indexOf(b[0]),
      );
      setImportingSite(site);
      setImportMsg((m) => ({ ...m, [site]: null }));
      const failures: Array<[string, unknown]> = [];
      let ok = false;
      for (const [id, label] of candidates) {
        try {
          const msg = await api.cookiesImportFromBrowser(site, id);
          const countMatch = /(\d+)/.exec(msg);
          setImportMsg((m) => ({
            ...m,
            [site]: {
              kind: "browserOk",
              browser: label,
              count: countMatch ? Number(countMatch[1]) : null,
              raw: msg,
            },
          }));
          ok = true;
          break;
        } catch (e) {
          failures.push([label, e]);
        }
      }
      if (!ok) {
        setImportMsg((m) => ({ ...m, [site]: { kind: "browserErr", failures } }));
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
      setUpdateErr(e);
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
      setUpdateMsg({ kind: "updated", version: v });
    } catch (e) {
      setUpdateErr(e);
    } finally {
      setUpdating(false);
    }
  }, []);

  const rollback = useCallback(async () => {
    setUpdating(true);
    setUpdateErr(null);
    try {
      setUpdateMsg({ kind: "rolledBack", file: await api.engineRollback() });
    } catch (e) {
      setUpdateErr(e);
    } finally {
      setUpdating(false);
    }
  }, []);

  const exportLogs = useCallback(async () => {
    try {
      const p = await api.exportLogs();
      setUpdateMsg({ kind: "logsExported", path: p });
      setUpdateErr(null);
    } catch (e) {
      setUpdateErr(e);
    }
  }, []);

  const reportMessage = report ? formatReportMessage(t, report) : null;
  const updateBannerText = updateMsg ? formatUpdateBanner(t, updateMsg) : null;

  return (
    <div className="page narrow">
      <h1>{t("settings.title")}</h1>

      <section className="card">
        <h3>{t("settings.language")}</h3>
        <select
          aria-label={t("settings.language")}
          value={currentLang}
          onChange={(e) => void handleLanguageChange(e.target.value as SupportedLanguage)}
        >
          {LANGUAGE_OPTIONS.map((opt) => (
            <option key={opt.code} value={opt.code}>
              {opt.label}
            </option>
          ))}
        </select>
        <p className="muted">{t("settings.languageHint")}</p>

        <h3>{t("settings.saveDir")}</h3>
        <input className="wide" value={get("save_dir")} disabled={!loaded} onChange={(e) => set("save_dir", e.target.value)} />
        <p className="muted">{t("settings.saveDirHint")}</p>

        <h3>{t("settings.proxy")}</h3>
        <input className="wide" value={get("proxy")} disabled={!loaded} placeholder="http://127.0.0.1:7890" onChange={(e) => set("proxy", e.target.value)} />
        <p className="muted">{t("settings.proxyHint")}</p>

        <h3>{t("settings.limitRate")}</h3>
        <input className="wide" value={get("limit_rate")} disabled={!loaded} placeholder="5M" onChange={(e) => set("limit_rate", e.target.value)} />
        <p className="muted">{t("settings.limitRateHint")}</p>

        <h3>{t("settings.audioFormat")}</h3>
        <select value={get("audio_format") || "m4a"} disabled={!loaded} onChange={(e) => set("audio_format", e.target.value)}>
          <option value="m4a">M4A</option>
          <option value="mp3">MP3</option>
        </select>

        <h3>{t("settings.clipboardDetect")}</h3>
        <label className="check-row">
          <input
            type="checkbox"
            checked={get("clipboard_detect") !== "0"}
            disabled={!loaded}
            onChange={(e) => set("clipboard_detect", e.target.checked ? "1" : "0")}
          />
          <span>{t("settings.clipboardDetectOn")}</span>
        </label>
        <p className="muted">{t("settings.clipboardDetectHint")}</p>

        <div className="action-row">
          <button className="primary" disabled={!loaded} onClick={() => void saveAll()}>
            {saved ? t("settings.saved") : t("settings.save")}
          </button>
        </div>
        {saveError != null && <div className="error-box">{errText(saveError)}</div>}
      </section>

      <section className="card">
        <h3>{t("settings.engine")}</h3>
        <div className="action-row">
          <button className="primary" onClick={() => void runCheck()} disabled={checking || repairing}>
            {checking ? t("settings.selfCheckRunning") : t("settings.selfCheck")}
          </button>
          <button
            className="primary"
            disabled={checking || repairing}
            onClick={() => void runRepair()}
            title={t("settings.repairHint")}
          >
            {repairing ? t("settings.repairing") : t("settings.repair")}
          </button>
          <button onClick={() => void checkUpdate()} disabled={updating}>{t("settings.engineUpdate")}</button>
          {update?.has_update && (
            <button className="primary" onClick={() => void applyUpdate()} disabled={updating}>
              {updating ? t("settings.engineUpdating") : t("settings.engineApplyUpdate")}
            </button>
          )}
          <button onClick={() => void rollback()} disabled={updating}>{t("settings.engineRollback")}</button>
          <button onClick={() => void exportLogs()}>{t("settings.exportLogs")}</button>
        </div>
        {update && (
          <p className="muted">
            {!update.has_update && update.latest_version !== "unknown"
              ? t("settings.engineVersionLineUpToDate", {
                  current: update.current_version ?? t("settings.engineNotInstalled"),
                  latest: update.latest_version,
                })
              : t("settings.engineVersionLine", {
                  current: update.current_version ?? t("settings.engineNotInstalled"),
                  latest: update.latest_version,
                })}
          </p>
        )}
        {updateErr != null && <div className="error-box">{errText(updateErr)}</div>}
        {updateBannerText && <div className="ok-box">{updateBannerText}</div>}
        {report && (
          <div className={`selfcheck ${report.data.ytdlp_ok && report.data.ffmpeg_ok ? "ok" : "bad"}`}>
            <p>{reportMessage}</p>
            <p className="muted">
              {t("settings.engineStatusLine", {
                ytdlp: report.data.ytdlp_version ?? t("settings.statusUnavailable"),
                ffmpeg: report.data.ffmpeg_ok ? t("settings.statusAvailable") : t("settings.statusMissing"),
              })}
            </p>
          </div>
        )}
      </section>

      <section className="card">
        <h3>{t("settings.cookies")}</h3>
        <p className="muted">{t("settings.cookiePrivacy")}</p>
        <p className="muted">{t("settings.importFromBrowserHint")}</p>
        {SITE_KEYS.map(({ key, labelKey }) => {
          const feedback = importMsg[key];
          const feedbackText = feedback ? formatCookieFeedback(t, feedback) : null;
          return (
            <div className="cookie-row" key={key}>
              <span className="cookie-name">{t(labelKey)}</span>
              <span className={hasCookie(key) ? "ok-text" : "muted"}>
                {hasCookie(key) ? t("settings.cookieConfigured") : t("settings.cookieMissing")}
              </span>
              <button
                className="primary"
                disabled={importingSite !== null}
                onClick={() => void importFromBrowser(key)}
              >
                {importingSite === key ? t("settings.importing") : t("settings.importFromBrowser")}
              </button>
              {key === "douyin" && (
                <button onClick={() => void generateDouyin()}>{t("settings.cookieGuestDouyin")}</button>
              )}
              <button onClick={() => void importCookies(key)}>{t("settings.cookieImport")}</button>
              {hasCookie(key) && (
                <button className="danger" onClick={() => void removeCookies(key)}>{t("settings.cookieDelete")}</button>
              )}
              {feedbackText && <span className="cookie-import-msg">{feedbackText}</span>}
            </div>
          );
        })}
      </section>
    </div>
  );
}

function formatReportMessage(t: TFunction, report: ReportState): string {
  if (report.kind === "selfcheck") {
    if (report.data.ytdlp_ok && report.data.ffmpeg_ok) return t("settings.selfCheckOk");
    if (report.data.ytdlp_ok && !report.data.ffmpeg_ok) return t("settings.selfCheckMissingFfmpeg");
    return t("settings.selfCheckMissingYtdlp");
  }
  const msg = report.data.message.trim();
  if (msg === "组件均正常，无需修复" || msg === "All components are healthy; no repair needed.") {
    return t("settings.repairNothingNeeded");
  }
  return msg;
}

function formatUpdateBanner(t: TFunction, banner: UpdateBanner): string {
  switch (banner.kind) {
    case "updated":
      return t("settings.engineUpdated", { version: banner.version });
    case "rolledBack":
      return t("settings.engineRolledBack", { file: banner.file });
    case "logsExported":
      return t("settings.logsExported", { path: banner.path });
  }
}

function formatCookieFeedback(t: TFunction, feedback: CookieFeedback): string {
  switch (feedback.kind) {
    case "imported":
      return t("settings.cookieImported");
    case "noBrowser":
      return t("settings.noBrowserFound");
    case "browserOk": {
      const detail =
        feedback.count != null
          ? t("settings.cookieImportedCount", { count: feedback.count })
          : feedback.raw;
      return t("settings.cookieBrowserResult", { browser: feedback.browser, message: detail });
    }
    case "browserErr":
      return errTextMerged(feedback.failures.map(([label, err]) => [label, errText(err)]));
    case "error":
      return errText(feedback.err);
  }
}

/** 把导入的 cookies 内容写入临时文件（内容不落日志；后端读取后加密存储） */
async function writeFileTemp(content: string): Promise<string> {
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<string>("write_temp_file", { content });
}
