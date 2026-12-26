// frontend-v2/src/lib/alarmsModel.test.ts
import { describe, expect, it } from 'vitest'
import { ackSummary, buildAlarmRows, filterRows, priorityOf } from './alarmsModel'
import type { Alarm } from '../api/overview'

const A = (over: Partial<Alarm>): Alarm => ({
  key: 'k',
  level: 'error',
  source: 'cx_gas',
  devid: 'dev1',
  message: 'm',
  ts: '2026-12-26T03:00:00Z',
  ...over,
})

describe('priorityOf：error/warn/info → P1/P3/P4', () => {
  it('映射与未知值兜底', () => {
    expect(priorityOf('error')).toEqual({ level: 'P1', tone: 'bad' })
    expect(priorityOf('warn')).toEqual({ level: 'P3', tone: 'warn' })
    expect(priorityOf('info')).toEqual({ level: 'P4', tone: 'info' })
    expect(priorityOf('weird').level).toBe('P4')
  })
})

describe('buildAlarmRows / filterRows', () => {
  const alarms = [
    A({ key: 'a', level: 'error', ts: '2026-12-26T03:00:01Z' }),
    A({ key: 'b', level: 'warn', ts: '2026-12-26T03:00:03Z', ack_by: 'admin', ack_ts: '2026-12-26T03:01:00Z' }),
    A({ key: 'c', level: 'info', ts: '2026-12-26T03:00:02Z', devid: null }),
  ]

  it('按时间倒序并带确认态', () => {
    const rows = buildAlarmRows(alarms)
    expect(rows.map((r) => r.key)).toEqual(['b', 'c', 'a'])
    expect(rows[0].acked).toBe(true)
    expect(rows[0].ackBy).toBe('admin')
    expect(rows[1].acked).toBe(false)
  })

  it('等级/确认态/关键字组合过滤', () => {
    const rows = buildAlarmRows(alarms)
    expect(filterRows(rows, { levels: 'all', ack: 'all', q: '' })).toHaveLength(3)
    expect(filterRows(rows, { levels: ['P1'], ack: 'all', q: '' }).map((r) => r.key)).toEqual(['a'])
    expect(filterRows(rows, { levels: 'all', ack: 'yes', q: '' }).map((r) => r.key)).toEqual(['b'])
    expect(filterRows(rows, { levels: 'all', ack: 'no', q: '' }).map((r) => r.key)).toEqual(['c', 'a'])
    expect(filterRows(rows, { levels: 'all', ack: 'all', q: 'dev1' }).map((r) => r.key)).toEqual(['b', 'a'])
  })

  it('ackSummary 文案包含三态计数', () => {
    expect(ackSummary({ acknowledged: 2, unchanged: 1, missing: 0 })).toBe('已确认 2 · 无变化 1 · 缺失 0')
  })
})
