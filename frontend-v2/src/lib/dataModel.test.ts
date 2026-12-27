// frontend-v2/src/lib/dataModel.test.ts
import { describe, expect, it } from 'vitest'
import {
  buildHistoryQueries,
  deviceTags,
  downsamplePoints,
  parseDateTimeLocal,
  clampInterval,
  isWritable,
  minMax,
  ownerInstOf,
  parseCell,
  qualityView,
  resolveWindow,
  splitByUnits,
  toDateTimeLocal,
} from './dataModel'

describe('parseCell：实时 cell 三/四元组 + 质量', () => {
  it('三元组缺省 good；四元组取 [quality, reason?]', () => {
    expect(parseCell([1700000000, '10:00:00', 12.5])).toMatchObject({ value: 12.5, quality: 'good' })
    expect(parseCell([1700000000, '10:00:00', null, ['bad', 'BadTimeout']])).toMatchObject({
      quality: 'bad',
      reason: 'BadTimeout',
    })
    expect(parseCell([1700000000, '10:00:00', 1, ['uncertain']])).toMatchObject({ quality: 'uncertain' })
    expect(parseCell('nope')).toBeNull()
    expect(parseCell([1])).toBeNull()
  })

  it('qualityView：good 不显示标记，非 good 给原因', () => {
    expect(qualityView('good')).toBe('')
    expect(qualityView('bad', 'BadTimeout')).toBe('⚠ BadTimeout')
    expect(qualityView('uncertain')).toBe('⚠ uncertain')
  })
})

describe('可写性：/tags effective 的 rw 是唯一事实源', () => {
  const tags = {
    'devA.temp': { rw: 'r' },
    'devA.setpoint': { rw: 'rw' },
  }
  it('rw=rw 才可写；派生/未登记点不可写', () => {
    expect(isWritable(tags, 'devA', 'setpoint')).toBe(true)
    expect(isWritable(tags, 'devA', 'temp')).toBe(false)
    expect(isWritable(tags, 'devA', 'derived')).toBe(false)
  })
})

describe('归属实例：从 roster 的设备绑定反查', () => {
  it('命中返回 inst_id；多宿主取第一个；未绑定 null', () => {
    const roster = [
      { inst_id: 'mb1', devices: [{ devid: 'devA' }] },
      { inst_id: 'cx1', devices: [{ devid: 'devA' }, { devid: 'devB' }] },
    ]
    expect(ownerInstOf(roster, 'devA')).toBe('mb1')
    expect(ownerInstOf(roster, 'devB')).toBe('cx1')
    expect(ownerInstOf(roster, 'nope')).toBeNull()
  })
})

describe('minMax：大数组不使用展开参数', () => {
  it('130000 个值仍能求 min/max（Math.min(...vals) 在此规模会 RangeError）', () => {
    const values = Array.from({ length: 130_000 }, (_, i) => (i % 2 ? -i : i))
    expect(minMax(values)).toEqual({ min: -129_999, max: 129_998 })
    expect(minMax([])).toBeNull()
  })
})

describe('downsamplePoints：大序列绘图前降采样', () => {
  it('10000 点压到 ≤2000 且保留首尾', () => {
    const points = Array.from({ length: 10_000 }, (_, i) => ({ ts: i, value: Math.sin(i / 50) }))
    const out = downsamplePoints(points, 2000)
    expect(out.length).toBeLessThanOrEqual(2000)
    expect(out.length).toBeGreaterThan(1000)
    expect(out[0]).toBe(points[0])
    expect(out.at(-1)).toBe(points.at(-1))
  })

  it('不超过上限时原样返回副本', () => {
    const points = [{ ts: 1, value: 1 }, { ts: 2, value: 2 }]
    expect(downsamplePoints(points, 2000)).toEqual(points)
    expect(downsamplePoints(points, 2000)).not.toBe(points)
  })

  it('保真：注入的窄脉冲极值仍被保留（LTTB 面积式）', () => {
    const spikes = [1234, 5000, 8765]
    const points = Array.from({ length: 10_000 }, (_, i) => ({ ts: i, value: 1 }))
    for (const s of spikes) points[s] = { ts: s, value: 1000 }
    const out = downsamplePoints(points, 1500)
    const kept = new Set(out.map((p) => p.ts))
    for (const s of spikes) expect(kept.has(s), `峰 ${s} 应保留`).toBe(true)
  })
})

describe('历史窗口与间隔钳制', () => {
  const now = new Date('2026-12-26T12:00:00Z').getTime()

  it('预设窗口：15m/1h/24h/today（秒）', () => {
    expect(resolveWindow('15m', now)).toEqual({ start: Math.floor(now / 1000) - 900, end: Math.floor(now / 1000) })
    expect(resolveWindow('1h', now).end - resolveWindow('1h', now).start).toBe(3600)
    expect(resolveWindow('24h', now).end - resolveWindow('24h', now).start).toBe(86400)
    const today = resolveWindow('today', now)
    expect(today.end - today.start).toBeGreaterThan(0)
    expect(today.end - today.start).toBeLessThanOrEqual(86400)
  })

  it('桶数上限 100000：超限自动放大间隔（clamped=true）', () => {
    const start = 0
    const end = 100000 * 60 * 2 // 200000 分钟 → 60s 桶超限
    const r = clampInterval(start, end, 60)
    expect(r.clamped).toBe(true)
    expect((end - start) / r.interval).toBeLessThanOrEqual(100000)
    const ok = clampInterval(0, 3600, 60)
    expect(ok).toEqual({ interval: 60, clamped: false })
  })
})

describe('buildHistoryQueries：多变量一请求批', () => {
  it('agg=raw 不带 agg/interval；聚合带 interval', () => {
    const q = buildHistoryQueries('devA', ['t1', 't2'], { start: 1, end: 3601, agg: 'raw', interval: 300, limit: 10000 })
    expect(q).toEqual([
      { dev_id: 'devA', tag: 't1', start: 1, end: 3601, limit: 10000 },
      { dev_id: 'devA', tag: 't2', start: 1, end: 3601, limit: 10000 },
    ])
    const q2 = buildHistoryQueries('devA', ['t1'], { start: 1, end: 3601, agg: 'avg', interval: 300, limit: 10000 })
    expect(q2[0]).toMatchObject({ agg: 'avg', interval: 300 })
  })
})

describe('FIX1/A4 splitByUnits：多单位序列按前两个单位分左右轴，其余跳过', () => {
  const series = [
    { name: 'flow', unit: 'm³/h', points: [] },
    { name: 'power', unit: 'kW', points: [] },
    { name: 'temp', unit: '°C', points: [] },
    { name: 'pf', points: [] },
  ]
  it('前两种单位入图（含同单位多序列），第三种起进 skipped；无单位按空串计一种', () => {
    const r = splitByUnits(series)
    expect(r.units).toEqual(['m³/h', 'kW'])
    expect(r.plotted.map((s) => s.name)).toEqual(['flow', 'power'])
    expect(r.skipped.map((s) => s.name)).toEqual(['temp', 'pf'])
  })

  it('显式 hidden 的序列不参与单位统计也不入图', () => {
    const r = splitByUnits(series, ['flow'])
    expect(r.units).toEqual(['kW', '°C'])
    expect(r.plotted.map((s) => s.name)).toEqual(['power', 'temp'])
    expect(r.skipped.map((s) => s.name)).toEqual(['pf'])
  })

  it('单单位 / 空输入', () => {
    expect(splitByUnits([{ name: 'a', unit: 'V', points: [] }]).skipped).toEqual([])
    expect(splitByUnits([]).plotted).toEqual([])
  })
})

describe('FIX3 deviceTags：设备全部点位（可写/只读 + 描述/单位）与控制页/数据页共用', () => {
  it('按 devid 前缀过滤并剥离前缀，保持 rw/desc/unit', () => {
    const tags = {
      'dev1.flow': { rw: 'r', desc: '瞬时流量', unit: 'm³/h' },
      'dev1.sp': { rw: 'rw' },
      'dev2.flow': { rw: 'r' },
    }
    expect(deviceTags(tags, 'dev1')).toEqual([
      { field: 'flow', rw: 'r', desc: '瞬时流量', unit: 'm³/h', writable: false },
      { field: 'sp', rw: 'rw', desc: '', unit: '', writable: true },
    ])
  })
})

describe('FIX3 历史自定义时间：datetime-local ↔ Unix 秒', () => {
  it('parseDateTimeLocal 解析本地时间；空/非法返回 null', () => {
    const ts = parseDateTimeLocal('2026-12-25T21:00')
    expect(ts).toBe(Math.floor(new Date(2026, 11, 25, 21, 0, 0).getTime() / 1000))
    expect(parseDateTimeLocal('')).toBeNull()
    expect(parseDateTimeLocal('bad')).toBeNull()
  })

  it('toDateTimeLocal 反向格式化（分钟精度，本地时区）', () => {
    const ts = Math.floor(new Date(2026, 11, 25, 22, 0, 0).getTime() / 1000)
    expect(toDateTimeLocal(ts)).toBe('2026-12-25T22:00')
  })
})
