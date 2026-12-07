import { useCallback, useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { api } from "../api";
import { errText, formatTaskError } from "../errors";
import { getCurrentLanguage } from "../i18n";
import { normalizeCoverUrl } from "../covers";
import { formatBytes, formatDuration } from "../format";
import { IconFolder, IconOpenFile, IconRefresh, IconSearch, IconTrash } from "../icons";
import type { Task } from "../types";

/** 文件类型筛选 */
type TypeFilter = "all" | "video" | "audio";
/** 排序方式 */
type SortKey = "recent" | "oldest" | "title";

export function HistoryPage(): React.ReactElement {
  const { t } = useTranslation();
  const lang = getCurrentLanguage();
  const [tasks, setTasks] = useState<Task[]>([]);
  const [confirmId, setConfirmId] = useState<string | null>(null);
  const [actionError, setActionError] = useState<unknown>(null);
  const [keyword, setKeyword] = useState("");
  const [typeFilter, setTypeFilter] = useState<TypeFilter>("all");
  const [sortKey, setSortKey] = useState<SortKey>("recent");

  const refresh = useCallback(async () => {
    try {
      const all = await api.listTasks(true);
      setTasks(all.filter((item) => ["done", "failed", "canceled"].includes(item.state)));
    } catch {
      /* 保持上一次状态 */
    }
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  const redownload = useCallback(
    async (task: Task) => {
      // 重新下载：复用原 URL 与格式，重新走一遍队列（保持原逻辑简单可预期）
      try {
        await api.createTask({
          url: task.url,
          site: task.site ?? "other",
          title: task.title,
          uploader: task.uploader,
          cover: task.cover,
          format_id: task.format_id,
          audio_only: task.audio_only,
          output_dir: task.output_dir,
        });
        await refresh();
      } catch (e) {
        setActionError(e);
      }
    },
    [refresh],
  );

  /** 搜索 + 类型筛选 + 排序（纯展示层处理，不改变任何下载/存储行为） */
  const visible = useMemo(() => {
    const kw = keyword.trim().toLowerCase();
    const filtered = tasks.filter((item) => {
      if (typeFilter === "video" && item.audio_only) return false;
      if (typeFilter === "audio" && !item.audio_only) return false;
      if (!kw) return true;
      return [item.title, item.output_path, item.url, item.uploader].some((v) => (v ?? "").toLowerCase().includes(kw));
    });
    const locale = lang === "zh-CN" ? "zh-Hans-CN" : "en-US";
    const sorted = [...filtered];
    sorted.sort((a, b) => {
      if (sortKey === "title") return (a.title ?? a.url).localeCompare(b.title ?? b.url, locale);
      const ta = a.finished_at ?? a.created_at;
      const tb = b.finished_at ?? b.created_at;
      return sortKey === "recent" ? tb - ta : ta - tb;
    });
    return sorted;
  }, [tasks, keyword, typeFilter, sortKey, lang]);

  /** 按「今天 / 更早」分组 */
  const groups = useMemo(() => {
    const todayStart = startOfToday();
    const today: Task[] = [];
    const earlier: Task[] = [];
    for (const item of visible) {
      ((item.finished_at ?? item.created_at) >= todayStart ? today : earlier).push(item);
    }
    return [
      { key: "today", label: t("history.groupToday"), items: today },
      { key: "earlier", label: t("history.groupEarlier"), items: earlier },
    ].filter((g) => g.items.length > 0);
  }, [visible, t]);

  return (
    <div className="page">
      <header className="page-head">
        <div>
          <h1>{t("history.title")}</h1>
          <p className="sub">{t("history.subtitle", { n: tasks.length })}</p>
        </div>
        <div className="toolbar">
          <label className="search">
            <IconSearch size={16} />
            <input
              type="search"
              placeholder={t("history.searchPlaceholder")}
              value={keyword}
              onChange={(e) => setKeyword(e.target.value)}
              aria-label={t("history.searchPlaceholder")}
            />
          </label>
          <select
            className="select"
            value={typeFilter}
            onChange={(e) => setTypeFilter(e.target.value as TypeFilter)}
            aria-label={t("history.filterLabel")}
          >
            <option value="all">{t("history.filterAll")}</option>
            <option value="video">{t("history.filterVideo")}</option>
            <option value="audio">{t("history.filterAudio")}</option>
          </select>
          <select
            className="select"
            value={sortKey}
            onChange={(e) => setSortKey(e.target.value as SortKey)}
            aria-label={t("history.sortLabel")}
          >
            <option value="recent">{t("history.sortRecent")}</option>
            <option value="oldest">{t("history.sortOldest")}</option>
            <option value="title">{t("history.sortTitle")}</option>
          </select>
        </div>
      </header>

      {actionError != null && <div className="error-box">{errText(actionError)}</div>}

      {tasks.length === 0 ? (
        <div className="empty">{t("history.empty")}</div>
      ) : visible.length === 0 ? (
        <div className="empty">{t("history.noMatch")}</div>
      ) : (
        groups.map((g) => (
          <section key={g.key}>
            <div className="group-head">
              <span>{g.label}</span>
              <span className="count">{t("history.groupCount", { count: g.items.length })}</span>
            </div>
            <div className="rec-list">
              {g.items.map((item) => (
                <RecordRow
                  key={item.id}
                  task={item}
                  confirming={confirmId === item.id}
                  onAskDelete={() => setConfirmId(item.id)}
                  onCancelAsk={() => setConfirmId(null)}
                  onDelete={(withFile) => {
                    // 删除（含文件删除）失败必须可见：文件可能被占用/移动
                    api.deleteTask(item.id, withFile)
                      .then(refresh)
                      .catch((e) => setActionError(e));
                    setConfirmId(null);
                  }}
                  onRedownload={() => void redownload(item)}
                  onError={(e) => setActionError(e)}
                />
              ))}
            </div>
          </section>
        ))
      )}
    </div>
  );
}

function RecordRow(props: {
  task: Task;
  confirming: boolean;
  onAskDelete: () => void;
  onCancelAsk: () => void;
  onDelete: (withFile: boolean) => void;
  onRedownload: () => void;
  onError: (e: unknown) => void;
}): React.ReactElement {
  const { t } = useTranslation();
  const { task, confirming, onAskDelete, onCancelAsk, onDelete, onRedownload, onError } = props;
  const outPath = task.state === "done" ? task.output_path : null;
  const meta = buildMeta(task);

  return (
    <article className="rec">
      <div className="rec-thumb">
        {task.cover ? <img src={normalizeCoverUrl(task.cover)} alt="" loading="lazy" referrerPolicy="no-referrer" /> : <div className="thumb-empty" aria-hidden />}
        {task.duration != null && Number.isFinite(task.duration) && (
          <span className="dur">{formatDuration(task.duration)}</span>
        )}
      </div>

      <div className="rec-body">
        <div className="rec-title-row">
          <span className="rec-title" title={task.title ?? task.url}>{task.title || task.url}</span>
          <span className={`tag ${task.state}`}>{t(`queue.stateNames.${task.state}`)}</span>
        </div>
        {meta.length > 0 && (
          <div className="rec-meta">
            {meta.map((m, i) => (
              <span className="rec-meta-item" key={`${m}-${i}`}>
                {i > 0 && <span className="dot">·</span>}
                {m}
              </span>
            ))}
          </div>
        )}
        {outPath && (
          <div className="rec-path" title={outPath}>{outPath}</div>
        )}
        {task.state === "failed" && (
          <div className="rec-path err-text">{formatTaskError(task.error_code, task.error_msg)}</div>
        )}
      </div>

      <div className="rec-actions">
        {outPath && (
          <>
            <button className="primary" onClick={() => void api.openFile(outPath).catch(onError)}>
              <IconOpenFile size={15} />
              {t("history.openFile")}
            </button>
            <button onClick={() => void api.revealFile(outPath).catch(onError)}>
              <IconFolder size={15} />
              {t("history.openFolder")}
            </button>
            <button onClick={onRedownload}>
              <IconRefresh size={15} />
              {t("history.redownload")}
            </button>
          </>
        )}
        {confirming ? (
          <>
            <button className="danger" onClick={() => onDelete(true)}>{t("history.deleteWithFile")}</button>
            <button className="danger" onClick={() => onDelete(false)}>{t("history.delete")}</button>
            <button onClick={onCancelAsk}>{t("queue.cancel")}</button>
          </>
        ) : (
          <button className="danger" onClick={onAskDelete}>
            <IconTrash size={15} />
            {t("history.delete")}
          </button>
        )}
      </div>
    </article>
  );
}

/** 元信息：格式 · 清晰度 · 体积（缺数据的项自动省略） */
function buildMeta(task: Task): string[] {
  const out: string[] = [];
  const ext = fileExt(task.output_path);
  if (ext) out.push(ext);
  const height = /(\d{3,4})p/i.exec(task.format_id ?? "")?.[1];
  if (height) out.push(`${height}P`);
  if (task.total_bytes != null && task.total_bytes > 0) out.push(formatBytes(task.total_bytes));
  return out;
}

function fileExt(path: string | null): string | null {
  if (!path) return null;
  const base = path.split(/[\\/]/).pop() ?? "";
  const i = base.lastIndexOf(".");
  if (i <= 0 || i === base.length - 1) return null;
  return base.slice(i + 1).toUpperCase();
}

function startOfToday(): number {
  const d = new Date();
  d.setHours(0, 0, 0, 0);
  return d.getTime();
}
