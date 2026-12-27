// frontend-v2/src/lib/nav.ts
// 导航单一事实源（AUV2-T4，设计标准 §6.1 / 原型）：3 组 + 设计规范页脚。
// 菜单名与图标顺序逐字对应原型；路由名须与 router.ts 的 name 一致（nav.test 守护）。

export interface NavItem {
  name: string
  label: string
  icon: string
}

export interface NavGroup {
  id: 'monitor' | 'assets' | 'system'
  title: string
  items: NavItem[]
}

export const NAV_GROUPS: NavGroup[] = [
  {
    id: 'monitor',
    title: '监控',
    items: [
      { name: 'overview', label: '总览', icon: 'dashboard' },
      { name: 'instances', label: '实例', icon: 'box' },
      { name: 'data', label: '数据', icon: 'database' },
      { name: 'alarms', label: '告警', icon: 'bell' },
      { name: 'control', label: '控制', icon: 'sliders' },
    ],
  },
  {
    id: 'assets',
    title: '模型与脚本',
    items: [
      { name: 'models', label: '设备模型', icon: 'cpu' },
      { name: 'scripts', label: '脚本和包', icon: 'code' },
      { name: 'market', label: '云端市场', icon: 'store' },
    ],
  },
  {
    id: 'system',
    title: '系统',
    items: [
      { name: 'syslogs', label: '系统日志', icon: 'file-text' },
      { name: 'integrations', label: '外部集成', icon: 'plug' },
      { name: 'config', label: '系统配置', icon: 'settings' },
    ],
  },
]

export const NAV_FOOT: NavItem[] = [{ name: 'design', label: '设计规范', icon: 'palette' }]

/** 按路由 meta.navGroup 取组标题（面包屑用；design 无组）。 */
export function groupTitle(id: unknown): string {
  return NAV_GROUPS.find((g) => g.id === id)?.title ?? ''
}
