/**
 * 错误载荷格式化。
 *
 * Tauri 命令返回 Err 时，前端收到的 rejection 是 Rust 错误的序列化值：
 * 本项目 AppError 序列化为 `{ code, message }` 对象（raw 原始报错不出后端）。
 * 直接 `String(e)` 会得到 "[object Object]"（真实 bug 反馈）。
 */

/** 把任意错误载荷转成可读文本；已知 {code,message} 结构优先取 message */
export function errText(e: unknown): string {
  if (typeof e === "string") return e;
  if (e instanceof Error) return e.message || String(e);
  if (e && typeof e === "object") {
    const obj = e as Record<string, unknown>;
    const message = typeof obj["message"] === "string" ? obj["message"] : null;
    const code = typeof obj["code"] === "string" ? obj["code"] : null;
    if (message && code) return `${message}（${code}）`;
    if (message) return message;
    if (code) return code;
    try {
      return JSON.stringify(e);
    } catch {
      return "未知错误";
    }
  }
  return String(e);
}

/** 多浏览器尝试失败时的聚合文案：若各浏览器错误一致则合并展示 */
export function errTextMerged(failures: Array<[label: string, message: string]>): string {
  if (failures.length === 0) return "";
  const labels = failures.map(([l]) => l).join("、");
  const unique = new Set(failures.map(([, m]) => m));
  if (unique.size === 1) {
    return `${labels}：${failures[0]?.[1] ?? ""}`;
  }
  return failures.map(([l, m]) => `${l}：${m}`).join("；");
}
