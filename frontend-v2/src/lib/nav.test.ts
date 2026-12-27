// frontend-v2/src/lib/nav.test.ts
// T4 红→绿起点：3 组导航（监控/模型与脚本/系统）+ 设计规范页脚，图标与原型一致，名字均可在路由表解析。
import { describe, expect, it } from 'vitest'
import { NAV_FOOT, NAV_GROUPS } from './nav'
import { router } from '../router'

describe('导航结构（设计标准 §6.1 / 原型）', () => {
  it('3 组、顺序与菜单名逐字一致，无右侧补充字符', () => {
    expect(NAV_GROUPS.map((g) => g.title)).toEqual(['监控', '模型与脚本', '系统'])
    expect(NAV_GROUPS[0].items.map((i) => i.label)).toEqual(['总览', '实例', '数据', '告警', '控制'])
    expect(NAV_GROUPS[1].items.map((i) => i.label)).toEqual(['设备模型', '脚本和包', '云端市场'])
    expect(NAV_GROUPS[2].items.map((i) => i.label)).toEqual(['系统日志', '外部集成', '系统配置'])
    expect(NAV_FOOT.map((i) => i.label)).toEqual(['设计规范'])
  })

  it('每个菜单项都有前置图标（与原型 sprite 同名）', () => {
    const icons = [...NAV_GROUPS.flatMap((g) => g.items), ...NAV_FOOT].map((i) => i.icon)
    expect(icons).toEqual([
      'dashboard',
      'box',
      'database',
      'bell',
      'sliders',
      'cpu',
      'code',
      'store',
      'file-text',
      'plug',
      'settings',
      'palette',
    ])
  })

  it('每个菜单项都能在路由表解析到对应路由名', () => {
    for (const item of [...NAV_GROUPS.flatMap((g) => g.items), ...NAV_FOOT]) {
      const r = router.resolve({ name: item.name })
      expect(r.matched.length, `路由 ${String(item.name)} 未注册`).toBe(1)
      expect(r.meta.title).toBe(item.label)
    }
  })
})
