/**
 * 文案任务实时状态归约测试（Node 内置 test runner）。
 * 锁定：事件→状态映射（阶段/进度/终态）、DB 行种子化、阶段文案完整性。
 */
import test from "node:test";
import assert from "node:assert/strict";
import { newLiveTranscript, reduceTranscriptEvent, seedFromTask } from "../src/transcript-state.ts";
import zhCN from "../src/i18n/locales/zh-CN.json" with { type: "json" };
import enUS from "../src/i18n/locales/en-US.json" with { type: "json" };
import type { TranscriptTask } from "../src/types.ts";

test("阶段事件进入 running 并更新阶段", () => {
  const map = new Map();
  const cur = reduceTranscriptEvent(map, { kind: "stage", id: "tr1", stage: "checking_subtitle" });
  assert.equal(cur.state, "running");
  assert.equal(cur.stage, "checking_subtitle");
  // 同一 id 的事件更新同一条目的**新快照**
  const again = reduceTranscriptEvent(map, { kind: "stage", id: "tr1", stage: "transcribing" });
  assert.equal(again.stage, "transcribing");
  assert.equal(map.get("tr1"), again);
});

test("回归：每次变化必须换新引用（否则 useSyncExternalStore 不重渲染，卡片卡死）", () => {
  const map = new Map();
  const first = reduceTranscriptEvent(map, { kind: "stage", id: "trX", stage: "checking_subtitle" });
  const second = reduceTranscriptEvent(map, { kind: "stage", id: "trX", stage: "downloading_subtitle" });
  const third = reduceTranscriptEvent(map, {
    kind: "state",
    id: "trX",
    state: "done",
    stage: "completed",
    source: "platform_subtitle",
    txt_path: "a.txt",
    srt_path: "a.srt",
    error_code: null,
    error_msg: null,
  });
  // 引用必须变化（Object.is 比较），否则 React 跳过重渲染
  assert.notEqual(first, second);
  assert.notEqual(second, third);
  assert.equal(map.get("trX"), third);
  // 旧快照必须保持不可变（防止已渲染的界面状态被回溯修改）
  assert.equal(first.stage, "checking_subtitle");
  assert.equal(first.state, "running");
  assert.equal(second.stage, "downloading_subtitle");
  assert.equal(second.state, "running");
});

test("进度事件更新百分比与字节", () => {
  const map = new Map();
  const cur = reduceTranscriptEvent(map, {
    kind: "progress",
    id: "tr2",
    stage: "transcribing",
    percent: 42,
    downloaded: 1000,
    total: 2000,
  });
  assert.equal(cur.percent, 42);
  assert.equal(cur.downloaded, 1000);
  assert.equal(cur.total, 2000);
  assert.equal(cur.state, "running");
});

test("完成事件带来源与文件路径，百分比归 100", () => {
  const map = new Map();
  reduceTranscriptEvent(map, {
    kind: "state",
    id: "tr3",
    state: "done",
    stage: "completed",
    source: "speech_recognition",
    txt_path: "D:\\dl\\a.txt",
    srt_path: "D:\\dl\\a.srt",
    error_code: null,
    error_msg: null,
  });
  const cur = map.get("tr3");
  assert.equal(cur.state, "done");
  assert.equal(cur.source, "speech_recognition");
  assert.equal(cur.txtPath, "D:\\dl\\a.txt");
  assert.equal(cur.srtPath, "D:\\dl\\a.srt");
  assert.equal(cur.percent, 100);
});

test("失败事件保留错误码与提示（下一步动作）", () => {
  const map = new Map();
  reduceTranscriptEvent(map, {
    kind: "state",
    id: "tr4",
    state: "failed",
    stage: "failed",
    source: null,
    txt_path: null,
    srt_path: null,
    error_code: "ASR_MODEL_MISSING",
    error_msg: "语音识别模型未安装，请点击「安装组件」下载后重试",
  });
  const cur = map.get("tr4");
  assert.equal(cur.state, "failed");
  assert.equal(cur.errorCode, "ASR_MODEL_MISSING");
  assert.match(cur.errorMsg ?? "", /安装组件/);
});

test("终态事件不回退已有阶段信息", () => {
  const map = new Map();
  reduceTranscriptEvent(map, { kind: "stage", id: "tr5", stage: "saving" });
  reduceTranscriptEvent(map, {
    kind: "state",
    id: "tr5",
    state: "done",
    stage: null,
    source: "platform_subtitle",
    txt_path: "a.txt",
    srt_path: "a.srt",
    error_code: null,
    error_msg: null,
  });
  assert.equal(map.get("tr5")?.stage, "saving");
});

test("DB 行种子化恢复最近一次提取卡片", () => {
  const task: TranscriptTask = {
    id: "tr6",
    url: "https://www.douyin.com/video/1",
    site: "douyin",
    title: "标题",
    uploader: "作者",
    duration: 60,
    state: "done",
    stage: "completed",
    source: "platform_subtitle",
    txt_path: "D:\\dl\\x.txt",
    srt_path: "D:\\dl\\x.srt",
    error_code: null,
    error_msg: null,
    created_at: 1,
    finished_at: 2,
  };
  const map = new Map([["tr6", newLiveTranscript("tr6")]]);
  const cur = seedFromTask(map, task);
  assert.equal(cur.state, "done");
  assert.equal(cur.source, "platform_subtitle");
  assert.equal(cur.txtPath, "D:\\dl\\x.txt");
  assert.equal(cur.percent, 100);
});

test("运行中轮询同步不清空进度；终态同步归位", () => {
  const map = new Map();
  const live = reduceTranscriptEvent(map, {
    kind: "progress",
    id: "tr7",
    stage: "transcribing",
    percent: 66,
    downloaded: 100,
    total: 200,
  });
  const runningRow: TranscriptTask = {
    id: "tr7",
    url: "https://www.douyin.com/video/1",
    site: "douyin",
    title: "标题",
    uploader: "作者",
    duration: 60,
    state: "running",
    stage: "transcribing",
    source: null,
    txt_path: null,
    srt_path: null,
    error_code: null,
    error_msg: null,
    created_at: 1,
    finished_at: null,
  };
  const synced = seedFromTask(map, runningRow);
  assert.equal(synced.percent, 66, "轮询不得清空已显示的进度");
  assert.notEqual(synced, live, "轮询同步同样必须换新引用");
  const doneRow: TranscriptTask = { ...runningRow, state: "done", stage: "completed", txt_path: "a.txt", srt_path: "a.srt" };
  const done = seedFromTask(map, doneRow);
  assert.equal(done.percent, 100);
  assert.equal(done.txtPath, "a.txt");
});

test("所有阶段都有中英文展示文案（界面不显示技术词）", () => {
  const stages = [
    "checking_subtitle",
    "downloading_subtitle",
    "downloading_audio",
    "preparing_audio",
    "transcribing",
    "saving",
    "completed",
    "failed",
    "canceled",
  ] as const;
  for (const [lang, locale] of [
    ["zh-CN", zhCN],
    ["en-US", enUS],
  ] as const) {
    for (const s of stages) {
      assert.ok(locale.transcript.stageNames[s], `[${lang}] 缺少阶段文案: ${s}`);
    }
    // 不得出现技术词（whisper.cpp / PCM / GGML 等只进日志）
    const allText = Object.values(locale.transcript.stageNames).join(" ");
    for (const word of ["whisper", "PCM", "GGML", "yt-dlp"]) {
      assert.ok(!allText.toLowerCase().includes(word.toLowerCase()), `[${lang}] 阶段文案不得出现技术词 ${word}`);
    }
  }
});
