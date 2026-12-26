// frontend-v2/src/lib/format.test.ts
// T5 红→绿起点：数字/时间格式化（zh-CN、tabular 数值、缺失值给 —）。
import { describe, expect, it } from 'vitest'
import { fmtCompact, fmtInt, fmtTime } from './format'

describe('fmtInt（zh-CN 千分位）', () => {
  it('整数千分位；非有限值给 —', () => {
    expect(fmtInt(1248)).toBe('1,248')
    expect(fmtInt(0)).toBe('0')
    expect(fmtInt(Number.NaN)).toBe('—')
  })
})

describe('fmtCompact（KPI 紧凑值，与原型一致）', () => {
  it('<1000 原样；千位 x.xk；万位 x.x万', () => {
    expect(fmtCompact(950)).toBe('950')
    expect(fmtCompact(1248)).toBe('1.2k')
    expect(fmtCompact(2100)).toBe('2.1k')
    expect(fmtCompact(12345)).toBe('1.2万')
  })
})

describe('fmtTime（本地时区 HH:mm:ss）', () => {
  it('ISO 时间输出本地时分秒；无效/缺失给 —', () => {
    const out = fmtTime('2026-12-26T10:00:05Z')
    expect(out).toMatch(/^\d{2}:\d{2}:\d{2}$/)
    expect(fmtTime(undefined)).toBe('—')
    expect(fmtTime('not-a-date')).toBe('—')
  })
})
