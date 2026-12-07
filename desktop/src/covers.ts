/**
 * 封面 URL 规范化（纯函数，三处封面 <img> 共用）。
 *
 * 背景：B 站图床 hdslb.com 带非 B 站 Referer 时返回 403（封面 <img> 已用
 * referrerPolicy="no-referrer" 解决），但其 URL 是 http://，会被 CSP 的
 * img-src HTTPS-only 拦截；hdslb 对同一资源支持 https，故仅把 B 站图床的
 * http 协议升为 https，其余站点 URL 一律原样返回。
 */

/** B 站图床域名（含子域，如 i0.hdslb.com） */
function isHdslbHost(hostname: string): boolean {
  return hostname === "hdslb.com" || hostname.endsWith(".hdslb.com");
}

export function normalizeCoverUrl(url: string): string {
  // 空值/非法 URL 不抛异常，交回原值（保持原有展示行为）
  if (!url) return url;
  try {
    const parsed = new URL(url);
    if (parsed.protocol === "http:" && isHdslbHost(parsed.hostname)) {
      // 解析已确认是 hdslb 的 http URL，只把协议头换成 https，其余保持原样
      return "https://" + url.slice(url.indexOf("://") + 3);
    }
    return url;
  } catch {
    return url;
  }
}
