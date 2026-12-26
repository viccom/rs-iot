// frontend-v2/src/lib/format.ts
// 统一格式化（AUV2 §5.3）：Intl zh-CN、本地时区、缺失值给 —。

const intFmt = new Intl.NumberFormat('zh-CN')
const timeFmt = new Intl.DateTimeFormat('zh-CN', {
  hour: '2-digit',
  minute: '2-digit',
  second: '2-digit',
  hour12: false,
})

export function fmtInt(n: number): string {
  if (!Number.isFinite(n)) return '—'
  return intFmt.format(Math.round(n))
}

/** KPI 紧凑值（与原型 1,248 / 2.1k 同口径）。 */
export function fmtCompact(n: number): string {
  if (!Number.isFinite(n)) return '—'
  const abs = Math.abs(n)
  if (abs < 1000) return fmtInt(n)
  if (abs < 10000) return `${(n / 1000).toFixed(1)}k`
  return `${(n / 10000).toFixed(1)}万`
}

/** ISO/毫秒/秒 → 本地 HH:mm:ss；无效给 —。 */
export function fmtTime(ts: string | number | undefined | null): string {
  if (ts === undefined || ts === null || ts === '') return '—'
  let d: Date
  if (typeof ts === 'number') {
    // 阈值区分秒/毫秒（1e12 ≈ 2001-09-09 之后为毫秒）
    d = new Date(ts > 1e12 ? ts : ts * 1000)
  } else {
    d = new Date(ts)
  }
  if (Number.isNaN(d.getTime())) return '—'
  return timeFmt.format(d)
}

/** 相对时间（"3 分钟前"），用于最近更新列。 */
export function fmtAgo(ts: number | string | undefined | null, now = Date.now()): string {
  if (ts === undefined || ts === null || ts === '') return '—'
  const ms = typeof ts === 'number' ? (ts > 1e12 ? ts : ts * 1000) : new Date(ts).getTime()
  if (Number.isNaN(ms)) return '—'
  const secs = Math.max(0, Math.round((now - ms) / 1000))
  if (secs < 60) return `${secs} 秒前`
  if (secs < 3600) return `${Math.round(secs / 60)} 分钟前`
  if (secs < 86400) return `${Math.round(secs / 3600)} 小时前`
  return `${Math.round(secs / 86400)} 天前`
}
