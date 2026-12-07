/**
 * IPC 封装：Tauri invoke 的类型化包装。
 * 在非 Tauri 环境（纯浏览器开发）自动切换 mock 数据，方便 UI 调试与自动化测试。
 * 前端不直接接触文件系统与子进程，只经本模块调用（AGENTS.md）。
 */
import { invoke as tauriInvoke } from "@tauri-apps/api/core";
import type {
  AsrStatus,
  NewLocalTranscriptInput,
  NewTaskInput,
  NewTranscriptInput,
  PickedLocalFile,
  ProbeResult,
  SelfCheckReport,
  Task,
  TranscriptTask,
  UpdateCheck,
} from "./types";

export const isTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

async function invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  if (!isTauri) {
    return mockInvoke<T>(cmd, args ?? {});
  }
  return tauriInvoke<T>(cmd, args);
}

// —— 命令包装 ——

export const api = {
  probeUrl: (text: string) => invoke<ProbeResult>("probe_url", { text }),
  createTask: (newTask: NewTaskInput) => invoke<string>("create_task", { new: newTask }),
  pauseTask: (id: string) => invoke<void>("pause_task", { id }),
  resumeTask: (id: string) => invoke<void>("resume_task", { id }),
  cancelTask: (id: string) => invoke<void>("cancel_task", { id }),
  retryTask: (id: string) => invoke<void>("retry_task", { id }),
  listTasks: (includeAll: boolean) => invoke<Task[]>("list_tasks", { includeAll }),
  deleteTask: (id: string, withFile: boolean) => invoke<void>("delete_task", { id, withFile }),
  getSettings: () => invoke<Array<[string, string]>>("get_settings"),
  setSetting: (key: string, value: string) => invoke<void>("set_setting", { key, value }),
  engineSelfcheck: () => invoke<SelfCheckReport>("engine_selfcheck"),
  engineRepair: () => invoke<SelfCheckReport>("engine_repair"),
  importCookies: (site: string, path: string) => invoke<void>("import_cookies", { site, path }),
  generateDouyinGuestCookies: () => invoke<void>("generate_douyin_guest_cookies"),
  deleteCookies: (site: string) => invoke<void>("delete_cookies", { site }),
  cookieStatus: () => invoke<Array<[string, boolean]>>("cookie_status"),
  detectBrowsers: () => invoke<Array<[string, string]>>("detect_browsers"),
  cookiesImportFromBrowser: (site: string, browser: string) =>
    invoke<string>("cookies_import_from_browser", { site, browser }),
  engineCheckUpdate: () => invoke<UpdateCheck>("engine_check_update"),
  engineUpdate: () => invoke<string>("engine_update"),
  engineRollback: () => invoke<string>("engine_rollback"),
  exportLogs: () => invoke<string>("export_logs"),
  openFile: (path: string) => invoke<void>("open_file", { path }),
  revealFile: (path: string) => invoke<void>("reveal_file", { path }),
  // —— 提取文案（v1.1） ——
  transcriptCreate: (newTask: NewTranscriptInput) => invoke<string>("transcript_create", { new: newTask }),
  transcriptCreateLocal: (newTask: NewLocalTranscriptInput) =>
    invoke<string>("transcript_create_local", { new: newTask }),
  pickLocalVideoFile: (lang?: string) => invoke<PickedLocalFile | null>("pick_local_video_file", lang ? { lang } : {}),
  transcriptCancel: (id: string) => invoke<void>("transcript_cancel", { id }),
  transcriptGet: (id: string) => invoke<TranscriptTask | null>("transcript_get", { id }),
  transcriptListRecent: (limit: number) => invoke<TranscriptTask[]>("transcript_list_recent", { limit }),
  transcriptComponentStatus: () => invoke<AsrStatus>("transcript_component_status"),
  transcriptInstallComponents: () => invoke<AsrStatus>("transcript_install_components"),
  /** 读取文案全文（后端校验路径必须属于该文案任务；前端不直接读文件系统） */
  transcriptReadText: (id: string) => invoke<string>("transcript_read_text", { id }),
};

/**
 * 窗口控制（自绘标题栏用）：最小化 / 最大化 / 关闭 / 状态查询。
 * 非 Tauri 环境（浏览器预览、截图）全部为无操作，界面照常渲染。
 */
export const windowApi = {
  async minimize(): Promise<void> {
    const w = await currentWindow();
    if (w) await w.minimize();
  },
  async toggleMaximize(): Promise<void> {
    const w = await currentWindow();
    if (w) await w.toggleMaximize();
  },
  async close(): Promise<void> {
    const w = await currentWindow();
    if (w) await w.close();
  },
  async isMaximized(): Promise<boolean> {
    const w = await currentWindow();
    return w ? await w.isMaximized() : false;
  },
  async setTitle(title: string): Promise<void> {
    const w = await currentWindow();
    if (w) await w.setTitle(title);
  },
  /** 订阅窗口尺寸变化（最大化/还原），返回取消订阅函数 */
  async onResized(cb: () => void): Promise<() => void> {
    const w = await currentWindow();
    if (!w) return () => {};
    return w.onResized(cb);
  },
};

async function currentWindow(): Promise<import("@tauri-apps/api/window").Window | null> {
  if (!isTauri) return null;
  const { getCurrentWindow } = await import("@tauri-apps/api/window");
  return getCurrentWindow();
}

// —— 浏览器 mock（仅开发；不覆盖任何真实 IPC 行为） ——

/** 构造 mock 历史记录的时间戳（daysAgo 天前的 hh:mm） */
function mockTime(daysAgo: number, hour: number, minute: number): number {
  const d = new Date();
  d.setDate(d.getDate() - daysAgo);
  d.setHours(hour, minute, 0, 0);
  return d.getTime();
}

/** 历史记录示例（仅用于浏览器预览界面，不参与真实界面逻辑） */
const mockTasks: Task[] = [
  {
    id: "mock-h1",
    url: "https://www.bilibili.com/video/BV1mockh1",
    site: "bilibili",
    title: "古风舞蹈 · 汉服之美",
    uploader: "国风小馆",
    cover: "/mock/thumbs/01.png",
    format_id: "1080p",
    audio_only: false,
    output_dir: "D:\\Downloads",
    output_path: "D:\\Downloads\\古风舞蹈 · 汉服之美.mp4",
    state: "done",
    progress: 100,
    total_bytes: 505413632,
    engine: "yt-dlp",
    error_code: null,
    error_msg: null,
    created_at: mockTime(0, 10, 12),
    finished_at: mockTime(0, 10, 15),
    duration: 222,
  },
  {
    id: "mock-h2",
    url: "https://www.bilibili.com/video/BV1mockh2",
    site: "bilibili",
    title: "琵琶行 · 盛世舞蹈",
    uploader: "国风小馆",
    cover: "/mock/thumbs/02.png",
    format_id: "1080p",
    audio_only: false,
    output_dir: "D:\\Downloads",
    output_path: "D:\\Downloads\\琵琶行 · 盛世舞蹈.mp4",
    state: "done",
    progress: 100,
    total_bytes: 546308096,
    engine: "yt-dlp",
    error_code: null,
    error_msg: null,
    created_at: mockTime(0, 9, 40),
    finished_at: mockTime(0, 9, 44),
    duration: 257,
  },
  {
    id: "mock-h3",
    url: "https://www.douyin.com/video/mockh3",
    site: "douyin",
    title: "身体和灵魂总有一个在路上",
    uploader: "旅行日记",
    cover: "/mock/thumbs/03.png",
    format_id: "1080p",
    audio_only: false,
    output_dir: "D:\\Downloads",
    output_path: "D:\\Downloads\\身体和灵魂总有一个在路上.mp4",
    state: "done",
    progress: 100,
    total_bytes: 726663168,
    engine: "yt-dlp",
    error_code: null,
    error_msg: null,
    created_at: mockTime(0, 8, 5),
    finished_at: mockTime(0, 8, 9),
    duration: 326,
  },
  {
    id: "mock-h4",
    url: "https://www.youtube.com/watch?v=mockh4",
    site: "youtube",
    title: "(G)I-DLE · Queencard",
    uploader: "(G)I-DLE",
    cover: "/mock/thumbs/04.png",
    format_id: "1080p",
    audio_only: false,
    output_dir: "D:\\Downloads",
    output_path: "D:\\Downloads\\(G)I-DLE · Queencard.mp4",
    state: "done",
    progress: 100,
    total_bytes: 299892736,
    engine: "yt-dlp",
    error_code: null,
    error_msg: null,
    created_at: mockTime(1, 21, 30),
    finished_at: mockTime(1, 21, 33),
    duration: 183,
  },
  {
    id: "mock-h5",
    url: "https://www.youtube.com/watch?v=mockh5",
    site: "youtube",
    title: "Catch Catch · M/V",
    uploader: "YENA",
    cover: "/mock/thumbs/05.png",
    format_id: "1080p",
    audio_only: false,
    output_dir: "D:\\Downloads",
    output_path: "D:\\Downloads\\Catch Catch · M/V.mp4",
    state: "done",
    progress: 100,
    total_bytes: 333447168,
    engine: "yt-dlp",
    error_code: null,
    error_msg: null,
    created_at: mockTime(1, 20, 2),
    finished_at: mockTime(1, 20, 5),
    duration: 209,
  },
  {
    id: "mock-h6",
    url: "https://www.bilibili.com/video/BV1mockh6",
    site: "bilibili",
    title: "无损音质 · 音乐现场合集",
    uploader: "现场音乐台",
    cover: "/mock/thumbs/06.png",
    format_id: "1080p",
    audio_only: false,
    output_dir: "D:\\Downloads",
    output_path: "D:\\Downloads\\无损音质 · 音乐现场合集.mp4",
    state: "done",
    progress: 100,
    total_bytes: 1331419955,
    engine: "yt-dlp",
    error_code: null,
    error_msg: null,
    created_at: mockTime(2, 22, 10),
    finished_at: mockTime(2, 22, 16),
    duration: 738,
  },
];
let mockSeq = 1;

/** 文案任务示例（浏览器预览用；不参与真实界面逻辑） */
const mockTranscripts: TranscriptTask[] = [
  {
    id: "mock-tr1",
    url: "https://www.douyin.com/video/mocktr1",
    site: "douyin",
    title: "身体和灵魂总有一个在路上",
    uploader: "旅行日记",
    duration: 326,
    state: "done",
    stage: "completed",
    source: "speech_recognition",
    txt_path: "D:\\Downloads\\旅行日记-身体和灵魂总有一个在路上 [mocktr1].txt",
    srt_path: "D:\\Downloads\\旅行日记-身体和灵魂总有一个在路上 [mocktr1].srt",
    error_code: null,
    error_msg: null,
    created_at: mockTime(0, 11, 2),
    finished_at: mockTime(0, 11, 6),
  },
];

const MOCK_TRANSCRIPT_TEXT = "大家好，欢迎来到本期视频。\n今天我们聊一聊旅行中最难忘的一件事。\n";
// 从 100 起：避免与示例任务 mock-tr1 撞 id（否则新建任务会复用示例卡片的实时状态）
let mockTranscriptSeq = 100;

function delay(ms: number): Promise<void> {
  return new Promise((r) => setTimeout(r, ms));
}

const MOCK_SETTINGS_KEY = "opengrab_mock_settings";

function readMockSettings(): Record<string, string> {
  try {
    if (typeof localStorage === "undefined") return {};
    const raw = localStorage.getItem(MOCK_SETTINGS_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw) as unknown;
    if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
      return parsed as Record<string, string>;
    }
  } catch {
    /* ignore */
  }
  return {};
}

function writeMockSettings(data: Record<string, string>): void {
  try {
    if (typeof localStorage !== "undefined") {
      localStorage.setItem(MOCK_SETTINGS_KEY, JSON.stringify(data));
    }
  } catch {
    /* ignore */
  }
}

async function mockInvoke<T>(cmd: string, args: Record<string, unknown>): Promise<T> {
  await delay(150);
  switch (cmd) {
    case "probe_url": {
      const text = String(args["text"] ?? "");
      const url = /https?:\/\/\S+/.exec(text)?.[0] ?? "";
      const result: ProbeResult = {
        url,
        site: "bilibili",
        shortLinkExpanded: false,
        info: {
          id: "BV1V6ho6cEQw",
          title: "《坦克模拟器-增强版》（mock 演示数据）",
          uploader: "马鹿blyat",
          duration: 110,
          thumbnail: null,
          webpage_url: url,
          url: url,
          formats: [
            { format_id: "1080p", ext: "mp4", height: 1080, fps: 30, vcodec: "avc1", acodec: null, filesize: null, filesize_approx: 42_000_000, tbr: 3000, note: null },
            { format_id: "720p", ext: "mp4", height: 720, fps: 30, vcodec: "avc1", acodec: null, filesize: null, filesize_approx: 21_000_000, tbr: 1500, note: null },
            { format_id: "480p", ext: "mp4", height: 480, fps: 30, vcodec: "avc1", acodec: null, filesize: null, filesize_approx: 12_000_000, tbr: 800, note: null },
          ],
          is_playlist: false,
          entries: [],
          subtitles: {},
          automatic_captions: {},
        },
      };
      return result as T;
    }
    case "create_task": {
      const t = args["new"] as NewTaskInput;
      const id = `mock-${mockSeq++}`;
      mockTasks.unshift({
        id,
        url: t.url,
        site: t.site,
        title: t.title,
        uploader: t.uploader,
        cover: null,
        format_id: t.format_id,
        audio_only: t.audio_only,
        output_dir: t.output_dir,
        output_path: null,
        state: "pending",
        progress: 0,
        total_bytes: null,
        engine: "yt-dlp",
        error_code: null,
        error_msg: null,
        created_at: Date.now(),
        finished_at: null,
      });
      return id as T;
    }
    case "list_tasks": {
      // includeAll=true → 全部任务（历史页用）；false → 仅进行中的任务（队列页用）
      const includeAll = args["includeAll"] === true;
      const rows = includeAll ? mockTasks : mockTasks.filter((t) => ["pending", "running", "paused"].includes(t.state));
      return [...rows] as T;
    }
    case "get_settings": {
      const defaults: Record<string, string> = {
        save_dir: "D:\\Downloads",
        proxy: "",
        limit_rate: "",
        audio_format: "m4a",
        theme: "dark",
        clipboard_detect: "1",
        language: "",
      };
      const stored = readMockSettings();
      const merged = { ...defaults, ...stored };
      return Object.entries(merged) as T;
    }
    case "set_setting": {
      const key = String(args["key"] ?? "");
      const value = String(args["value"] ?? "");
      const stored = readMockSettings();
      stored[key] = value;
      writeMockSettings(stored);
      return undefined as T;
    }
    case "engine_selfcheck":
      return { ytdlp_ok: true, ytdlp_version: "mock-2026.08.19", ffmpeg_ok: true, engine_path: null, message: "引擎自检通过" } as T;
    case "cookie_status":
      return [["douyin", true], ["bilibili", false], ["youtube", false]] as T;
    case "detect_browsers":
      return [["chrome", "Chrome"], ["edge", "Edge"]] as T;
    case "cookies_import_from_browser":
      return "已导入 12 条该站点 Cookie" as T;
    case "engine_check_update":
      return { current_version: "2026.08.19", latest_version: "2026.08.19", has_update: false } as T;
    case "engine_repair":
      return { ytdlp_ok: true, ytdlp_version: "mock-2026.08.19", ffmpeg_ok: true, engine_path: null, message: "组件均正常，无需修复" } as T;
    case "export_logs":
      return "D:\\Downloads\\opengrab-logs.zip" as T;
    case "transcript_create": {
      const t = args["new"] as NewTranscriptInput;
      const id = `mock-tr${mockTranscriptSeq++}`;
      mockTranscripts.unshift({
        id,
        url: t.url,
        site: t.site,
        title: t.title,
        uploader: t.uploader,
        duration: t.duration,
        state: "pending",
        stage: null,
        source: null,
        txt_path: null,
        srt_path: null,
        error_code: null,
        error_msg: null,
        created_at: Date.now(),
        finished_at: null,
      });
      return id as T;
    }
    case "pick_local_video_file": {
      const picked: PickedLocalFile = {
        path: "D:\\Videos\\本地演示视频.mp4",
        name: "本地演示视频.mp4",
      };
      return picked as T;
    }
    case "transcript_create_local": {
      const t = args["new"] as NewLocalTranscriptInput;
      const id = `mock-tr${mockTranscriptSeq++}`;
      const base = t.file_path.split(/[\\/]/).pop()?.replace(/\.[^.]+$/, "") || "本地视频";
      mockTranscripts.unshift({
        id,
        url: t.file_path,
        site: "local",
        title: base,
        uploader: null,
        duration: null,
        state: "pending",
        stage: "preparing_audio",
        source: null,
        txt_path: null,
        srt_path: null,
        error_code: null,
        error_msg: null,
        created_at: Date.now(),
        finished_at: null,
      });
      return id as T;
    }
    case "transcript_cancel": {
      const id = String(args["id"] ?? "");
      const row = mockTranscripts.find((t) => t.id === id);
      if (row && (row.state === "pending" || row.state === "running")) row.state = "canceled";
      return undefined as T;
    }
    case "transcript_get": {
      // 模拟后端异步完成：入队 1.5 秒后该任务视为完成（验证卡片轮询兜底后能自动切换）
      const id = String(args["id"] ?? "");
      const row = mockTranscripts.find((t) => t.id === id);
      if (!row) return null as T;
      if (row.state === "pending" && Date.now() - row.created_at > 1500) {
        row.state = "done";
        row.stage = "completed";
        row.source = "speech_recognition";
        row.txt_path = "D:\\Downloads\\mock-transcript.txt";
        row.srt_path = "D:\\Downloads\\mock-transcript.srt";
        row.finished_at = Date.now();
      }
      return row as T;
    }
    case "transcript_list_recent": {
      const limit = typeof args["limit"] === "number" ? (args["limit"] as number) : 5;
      return mockTranscripts.slice(0, limit) as T;
    }
    case "transcript_component_status":
      return {
        whisper_ok: true,
        whisper_version: "1.9.5",
        model_key: "large-v3-turbo-q5_0",
        model_ok: true,
        model_size_bytes: 574_041_195,
        model_path: "C:\\mock\\engine\\asr\\models\\ggml-large-v3-turbo-q5_0.bin",
        install_required: false,
      } as T;
    case "transcript_install_components":
      return {
        whisper_ok: true,
        whisper_version: "1.9.5",
        model_key: "large-v3-turbo-q5_0",
        model_ok: true,
        model_size_bytes: 574_041_195,
        model_path: "C:\\mock\\engine\\asr\\models\\ggml-large-v3-turbo-q5_0.bin",
        install_required: false,
      } as T;
    case "transcript_read_text":
      return MOCK_TRANSCRIPT_TEXT as T;
    default:
      // 未知命令必须显式失败：静默返回 undefined 会把类型错误掩盖成「数据为空」
      throw new Error(`mock 未实现的命令: ${cmd}`);
  }
}
