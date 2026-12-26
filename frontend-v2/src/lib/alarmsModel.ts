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
