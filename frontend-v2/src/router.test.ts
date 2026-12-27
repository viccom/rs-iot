// frontend-v2/src/router.test.ts
// T1 红→绿起点：路由表完整性（12 业务路由 + login + 404 + 5 条旧路由重定向）。
// 只断言路径/命名/元信息，不渲染组件、不触网。
import { describe, expect, it } from 'vitest'
import { appRoutes, router } from './router'

const BUSINESS = [
  { path: '/overview', name: 'overview', title: '总览', group: 'monitor' },
  { path: '/instances', name: 'instances', title: '实例', group: 'monitor' },
  { path: '/data', name: 'data', title: '数据', group: 'monitor' },
  { path: '/alarms', name: 'alarms', title: '告警', group: 'monitor' },
  { path: '/control', name: 'control', title: '控制', group: 'monitor' },
  { path: '/models', name: 'models', title: '设备模型', group: 'assets' },
  { path: '/scripts', name: 'scripts', title: '脚本和包', group: 'assets' },
  { path: '/market', name: 'market', title: '云端市场', group: 'assets' },
  { path: '/syslogs', name: 'syslogs', title: '系统日志', group: 'system' },
  { path: '/integrations', name: 'integrations', title: '外部集成', group: 'system' },
  { path: '/config', name: 'config', title: '系统配置', group: 'system' },
  { path: '/design', name: 'design', title: '设计规范', group: 'design' },
] as const

const LEGACY_REDIRECTS = [
  { path: '/dashboard', target: '/overview' },
  { path: '/telemetry', target: '/data' },
  { path: '/collectors', target: '/instances' },
  { path: '/lua', target: '/scripts' },
  { path: '/diagnostics', target: '/syslogs' },
] as const

describe('v2 路由表', () => {
  it('包含 12 条业务路由，路径/命名/标题/分组与导航约定一致', () => {
    for (const r of BUSINESS) {
      const route = router.resolve(r.path)
      expect(route.name, `路由 ${r.path} 未注册`).toBe(r.name)
      expect(route.meta.title).toBe(r.title)
      expect(route.meta.navGroup).toBe(r.group)
      expect(route.meta.auth, `${r.path} 应受鉴权保护`).toBe(true)
    }
  })

  it('包含 /login（公开）与 catch-all 404', () => {
    const login = router.resolve('/login')
    expect(login.name).toBe('login')
    expect(login.meta.auth).toBeFalsy()

    const missing = router.resolve('/no-such-page')
    expect(missing.name).toBe('notFound')
    expect(missing.meta.title).toBe('页面不存在')
  })

  it('根路径与 5 条旧路由重定向到 v2 路径', () => {
    expect(router.resolve('/').matched.length).toBe(1)
    const root = appRoutes.find((r) => r.path === '/')
    expect(root?.redirect).toBe('/overview')

    for (const { path, target } of LEGACY_REDIRECTS) {
      const rec = appRoutes.find((r) => r.path === path)
      expect(rec, `缺少旧路由 ${path}`).toBeTruthy()
      expect(rec?.redirect).toBe(target)
    }
  })

  it('业务路由全部懒加载（构建期按路由分包）', () => {
    for (const r of BUSINESS) {
      const rec = appRoutes.find((x) => x.path === r.path)
      expect(typeof rec?.component, `${r.path} 应使用动态 import`).toBe('function')
    }
  })
})
