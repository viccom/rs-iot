// frontend-v2/src/lib/stdlibModel.test.ts
import { describe, expect, it } from 'vitest'
import { stdlibSourceTone, stdlibSyncSummary, stdlibVersionLabel } from './stdlibModel'

describe('AUV2-C Lua 标准库纯逻辑', () => {
  it('版本标签：有 version 加 v 前缀，空版本回落 seed 内置', () => {
    expect(stdlibVersionLabel('1.4.0')).toBe('v1.4.0')
    expect(stdlibVersionLabel(null)).toBe('seed 内置')
  })
  it('来源徽标：synced → ok，其余 off', () => {
    expect(stdlibSourceTone('synced')).toBe('ok')
    expect(stdlibSourceTone('seed')).toBe('off')
  })
  it('同步摘要：report + reloaded + warnings', () => {
    const s = stdlibSyncSummary({
      report: { added: 1, updated: 2, removed: 0, version: '1.4.1' },
      reloaded: [{ inst_id: 'cx_gas', result: 'ok' }, { inst_id: 'cx_power' }],
      warnings: ['w1'],
    })
    expect(s).toContain('added 1 / updated 2 / removed 0 / version v1.4.1')
    expect(s).toContain('reloaded cx_gas(ok), cx_power')
    expect(s).toContain('警告 1 条')
    expect(stdlibSyncSummary({})).toContain('reloaded 无')
  })
})
