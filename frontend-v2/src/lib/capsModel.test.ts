// frontend-v2/src/lib/capsModel.test.ts
// FIX2 红→绿起点：能力位门禁（devmodel_market / lua_package_market / history / integrations_actions）。
import { describe, expect, it } from 'vitest'
import { capsAllow, historyGate, marketGate } from './capsModel'

describe('FIX2 capsAllow：未知/未加载按允许（不阻断），明确 false 才禁用', () => {
  it('undefined / 缺失键 → true；false → false；true → true', () => {
    expect(capsAllow({}, 'history')).toBe(true)
    expect(capsAllow(undefined, 'history')).toBe(true)
    expect(capsAllow({ history: false }, 'history')).toBe(false)
    expect(capsAllow({ history: true }, 'history')).toBe(true)
  })
})

describe('FIX2 historyGate：能力位 + /sysstatus.history 决定历史页可用态', () => {
  it('能力位 false → 未编译，禁用', () => {
    const g = historyGate(false, { enabled: true, engine: 'ok', series: 5 })
    expect(g.available).toBe(false)
    expect(g.label).toContain('未编译')
  })

  it('sysstatus.history.enabled=false → 未启用，给启用提示；engine 非 ok → 异常但可查？不阻断展示状态', () => {
    const off = historyGate(true, { feature: true, enabled: false })
    expect(off.available).toBe(false)
    expect(off.label).toContain('未启用')
    expect(off.note).toContain('[history].enabled')
    const bad = historyGate(true, { enabled: true, engine: 'init_failed' })
    expect(bad.available).toBe(false)
    expect(bad.note).toContain('init_failed')
    const ok = historyGate(true, { enabled: true, engine: 'ok', series: 12 })
    expect(ok).toMatchObject({ available: true, label: '历史存储已启用' })
    expect(ok.note).toBe('')
  })

  it('未取到 sysstatus（null）时默认可用（不阻断已有查询）', () => {
    expect(historyGate(true, null).available).toBe(true)
  })
})

describe('FIX2 marketGate：按市场 Tab 取能力位', () => {
  it('scripts → lua_package_market，models → devmodel_market；禁用时给原因', () => {
    expect(marketGate('scripts', { lua_package_market: false }).ok).toBe(false)
    expect(marketGate('scripts', { lua_package_market: false }).reason).toContain('lua-http')
    expect(marketGate('scripts', { devmodel_market: false }).ok).toBe(true)
    expect(marketGate('models', { devmodel_market: false }).ok).toBe(false)
  })
})
