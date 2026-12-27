// frontend-v2/src/lib/alarmsModel.ts
// 告警页纯逻辑（AUV2-T8）：等级映射、行模型、筛选、ack 结果文案。
import type { Alarm } from '../api/overview'
import { fmtTime } from './format'
import type { Tone } from './overviewModel'

export type Priority = 'P1' | 'P3' | 'P4'

const MAP: Record<string, { level: Priority; tone: Tone }> = {
  error: { level: 'P1', tone: 'bad' },
  warn: { level: 'P3', tone: 'warn' },
  info: { level: 'P4', tone: 'info' },
}

export function priorityOf(level: string): { level: Priority; tone: Tone } {
  return MAP[level] ?? MAP.info
}

export interface AlarmRow {
  key: string
  level: string
  priority: Priority
  tone: Tone
  message: string
  source: string
  devid: string
  count: number
  firstTime: string
  acked: boolean
  ackBy: string
  ackTime: string
}

export function buildAlarmRows(alarms: Alarm[]): AlarmRow[] {
  return [...alarms]
    .sort((a, b) => (a.ts < b.ts ? 1 : a.ts > b.ts ? -1 : 0))
    .map((a) => {
      const p = priorityOf(a.level)
      return {
        key: a.key,
        level: a.level,
        priority: p.level,
        tone: p.tone,
        message: a.message,
        source: a.source ?? '',
        devid: a.devid ?? '—',
        count: Number(a.count ?? 1),
        firstTime: fmtTime(a.first_ts ?? a.ts),
        acked: !!a.ack_by,
        ackBy: a.ack_by ?? '',
        ackTime: a.ack_ts ? fmtTime(a.ack_ts) : '',
      }
    })
}

export type AckFilter = 'all' | 'yes' | 'no'

export function filterRows(
  rows: AlarmRow[],
  opts: { levels: Priority[] | 'all'; ack: AckFilter; q: string },
): AlarmRow[] {
  const q = opts.q.trim().toLowerCase()
  return rows.filter((r) => {
    if (opts.levels !== 'all' && !opts.levels.includes(r.priority)) return false
    if (opts.ack === 'yes' && !r.acked) return false
    if (opts.ack === 'no' && r.acked) return false
    if (q && !`${r.key} ${r.message} ${r.source} ${r.devid}`.toLowerCase().includes(q)) return false
    return true
  })
}

export function ackSummary(r: { acknowledged: number; unchanged: number; missing: number }): string {
  return `已确认 ${r.acknowledged} · 无变化 ${r.unchanged} · 缺失 ${r.missing}`
}

export function countByPriority(rows: AlarmRow[]): Record<'all' | Priority, number> {
  return {
    all: rows.length,
    P1: rows.filter((r) => r.priority === 'P1').length,
    P3: rows.filter((r) => r.priority === 'P3').length,
    P4: rows.filter((r) => r.priority === 'P4').length,
  }
}

/** SSE `alarm` 帧（`src/event_bus.rs` EventPayload::Alarm；ack 为 action，非独立 kind）。 */
export interface AlarmFrame {
  kind?: string
  action: 'fire' | 'clear' | 'ack' | string
  key: string
  level?: string
  source?: string
  devid?: string | null
  message?: string
  first_ts?: string
  ack_by?: string | null
  ack_ts?: string | null
  ts?: string
}

/**
 * 把 SSE alarm 帧并入行列表（增量，不整表重拉）：
 * - fire：已存在则更新字段（**保留**已有确认信息与首次时间），不存在则置顶新增；
 * - ack：更新确认人/时间（告警仍活跃保留在列）；
 * - clear：移除该 key。
 */
export function applyAlarmFrame(rows: AlarmRow[], f: AlarmFrame): AlarmRow[] {
  if (!f || !f.key) return rows
  const idx = rows.findIndex((r) => r.key === f.key)
  if (f.action === 'clear') {
    return idx < 0 ? rows : rows.filter((r) => r.key !== f.key)
  }
  if (f.action === 'ack') {
    if (idx < 0) return rows
    const cur = rows[idx]
    const next: AlarmRow = {
      ...cur,
      acked: true,
      ackBy: f.ack_by ?? cur.ackBy,
      ackTime: f.ack_ts ? fmtTime(f.ack_ts) : cur.ackTime,
    }
    const copy = [...rows]
    copy[idx] = next
    return copy
  }
  if (idx >= 0) {
    const cur = rows[idx]
    const p = priorityOf(f.level ?? cur.level)
    const next: AlarmRow = {
      ...cur,
      level: f.level ?? cur.level,
      priority: p.level,
      tone: p.tone,
      message: f.message ?? cur.message,
      source: f.source ?? cur.source,
      devid: f.devid ?? cur.devid,
      // RV-16：重复 fire 累加次数（帧不带 count；清确认态不动）
      count: cur.count + 1,
    }
    const copy = [...rows]
    copy[idx] = next
    return copy
  }
  const p = priorityOf(f.level ?? 'info')
  const row: AlarmRow = {
    key: f.key,
    level: f.level ?? 'info',
    priority: p.level,
    tone: p.tone,
    message: f.message ?? '',
    source: f.source ?? '',
    devid: f.devid ?? '—',
    count: 1,
    firstTime: fmtTime(f.first_ts ?? f.ts),
    acked: !!f.ack_by,
    ackBy: f.ack_by ?? '',
    ackTime: f.ack_ts ? fmtTime(f.ack_ts) : '',
  }
  return [row, ...rows]
}

/** 确认态计数（确认态 chips 的 .n）。 */
export function countByAck(rows: AlarmRow[]): { all: number; yes: number; no: number } {
  const yes = rows.filter((r) => r.acked).length
  return { all: rows.length, yes, no: rows.length - yes }
}
