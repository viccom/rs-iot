// frontend-v2/src/lib/format.test.ts
// T5 红→绿起点：数字/时间格式化（zh-CN、tabular 数值、缺失值给 —）。
import { describe, expect, it } from 'vitest'
import { fmtCompact, fmtInt, fmtNum, fmtTime, fmtValue } from './format'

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

describe('FIX6 fmtNum/fmtValue（实时/历史值可读化）', () => {
  it('浮点收敛：中等值 2 位、千位 1 位千分位、小数 3 位有效、去尾零', () => {
    expect(fmtNum(46.149131774902344)).toBe('46.15')
    expect(fmtNum(12.5)).toBe('12.5')
    expect(fmtNum(12)).toBe('12')
    expect(fmtNum(110808.578125)).toBe('110,808.6')
    expect(fmtNum(0.209)).toBe('0.209')
    expect(fmtNum(0)).toBe('0')
    expect(fmtNum(Number.NaN)).toBe('—')
  })
  it('fmtValue：字符串数字按数收敛，true/false 显示是/否，空值 —，普通文本原样', () => {
    expect(fmtValue('46.149131774902344')).toBe('46.15')
    expect(fmtValue('1009.5785522460938')).toBe('1,009.6')
    expect(fmtValue('true')).toBe('是')
    expect(fmtValue(false)).toBe('否')
    expect(fmtValue('run_ok')).toBe('run_ok')
    expect(fmtValue(null)).toBe('—')
    expect(fmtValue('')).toBe('—')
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
