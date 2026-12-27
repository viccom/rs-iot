// frontend-v2/src/lib/alarmsModel.test.ts
import { describe, expect, it } from 'vitest'
import { ackSummary, applyAlarmFrame, buildAlarmRows, countByAck, filterRows, priorityOf } from './alarmsModel'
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

describe('FIX2 applyAlarmFrame：SSE alarm 帧增量（fire/clear/ack）', () => {
  const base = buildAlarmRows([
    { key: 'a', level: 'error', source: 'cx', devid: 'd1', message: 'm1', ts: '2026-12-26T03:00:02Z', count: 4, first_ts: '2026-12-26T02:00:00Z' },
    { key: 'b', level: 'warn', source: 'cx', devid: 'd2', message: 'm2', ts: '2026-12-26T03:00:01Z', count: 1, ack_by: 'admin', ack_ts: '2026-12-26T03:00:30Z' },
  ])

  it('fire 新增到顶部；已存在的 key 更新值但不清确认、不丢首次时间', () => {
    const n = applyAlarmFrame(base, { kind: 'alarm', action: 'fire', key: 'c', level: 'info', source: 's', devid: null, message: 'm3', first_ts: '2026-12-26T03:01:00Z', ts: '2026-12-26T03:01:00Z' })
    expect(n.map((r) => r.key)).toEqual(['c', 'a', 'b'])
    expect(n[0]).toMatchObject({ priority: 'P4', message: 'm3', count: 1, acked: false })
    expect(n[0].devid).toBe('—')

    // RV-16：已有告警再次 fire 时 count 在现有值上累加（不被帧里缺省 count 覆盖）
    const acked = applyAlarmFrame(base, { kind: 'alarm', action: 'fire', key: 'b', level: 'warn', message: 'm2-updated', ts: '2026-12-26T03:02:00Z' })
    const b = acked.find((r) => r.key === 'b')!
    expect(b.message).toBe('m2-updated')
    expect(b.acked).toBe(true)
    expect(b.ackBy).toBe('admin')
    expect(b.count).toBe(2)
    const again = applyAlarmFrame(base, { kind: 'alarm', action: 'fire', key: 'a', level: 'error', message: 'm1', ts: '2026-12-26T03:03:00Z' })
    expect(again.find((r) => r.key === 'a')!.count).toBe(5)
  })

  it('ack 只更新确认字段并保留在列；clear 删除行', () => {
    const acked = applyAlarmFrame(base, { kind: 'alarm', action: 'ack', key: 'a', ack_by: 'ops', ack_ts: '2026-12-26T03:05:00Z', ts: '2026-12-26T03:05:00Z' })
    expect(acked.find((r) => r.key === 'a')).toMatchObject({ acked: true, ackBy: 'ops' })
    expect(acked).toHaveLength(2)

    const cleared = applyAlarmFrame(base, { kind: 'alarm', action: 'clear', key: 'a' })
    expect(cleared.map((r) => r.key)).toEqual(['b'])
    // 未知 key 的 ack / clear 不改动
    expect(applyAlarmFrame(base, { kind: 'alarm', action: 'ack', key: 'zzz' })).toEqual(base)
    expect(applyAlarmFrame(base, { kind: 'alarm', action: 'clear', key: 'zzz' })).toEqual(base)
  })

  it('countByAck：全部 / 已确认 / 未确认', () => {
    expect(countByAck(base)).toEqual({ all: 2, yes: 1, no: 1 })
  })
})
