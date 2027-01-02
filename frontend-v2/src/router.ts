// frontend-v2/src/router.ts
// v2 路由表（AUV2 计划 §3.2）：12 业务路由 + 登录 + 404 + 5 条旧路由重定向。
// T1 阶段全部视图为占位薄壳（T4/T5–T13 逐一替换）；路由元信息（title/navGroup/auth）
// 是壳层导航与面包屑的单一事实源。
import { createRouter, createWebHistory, type RouteRecordRaw } from 'vue-router'
import { safeGet } from './lib/storage'

export type NavGroup = 'monitor' | 'assets' | 'system' | 'design'

export const appRoutes: RouteRecordRaw[] = [
  {
    path: '/login',
    name: 'login',
    component: () => import('./views/LoginView.vue'),
    meta: { title: '登录' },
  },
  { path: '/', redirect: '/overview' },
  {
    path: '/overview',
    name: 'overview',
    component: () => import('./views/OverviewView.vue'),
    meta: { title: '总览', navGroup: 'monitor', auth: true },
  },
  {
    path: '/instances',
    name: 'instances',
    component: () => import('./views/InstancesView.vue'),
    meta: { title: '实例', navGroup: 'monitor', auth: true },
  },
  {
    path: '/data',
    name: 'data',
    component: () => import('./views/DataView.vue'),
    meta: { title: '数据', navGroup: 'monitor', auth: true },
  },
  {
    path: '/alarms',
    name: 'alarms',
    component: () => import('./views/AlarmsView.vue'),
    meta: { title: '告警', navGroup: 'monitor', auth: true },
  },
  {
    path: '/control',
    name: 'control',
    component: () => import('./views/ControlView.vue'),
    meta: { title: '控制', navGroup: 'monitor', auth: true },
  },
  {
    path: '/models',
    name: 'models',
    component: () => import('./views/ModelsView.vue'),
    meta: { title: '设备模型', navGroup: 'assets', auth: true },
  },
  {
    path: '/scripts',
    name: 'scripts',
    component: () => import('./views/ScriptsView.vue'),
    meta: { title: '脚本和包', navGroup: 'assets', auth: true },
  },
  {
    path: '/market',
    name: 'market',
    component: () => import('./views/MarketView.vue'),
    meta: { title: '云端市场', navGroup: 'assets', auth: true },
  },
  {
    path: '/syslogs',
    name: 'syslogs',
    component: () => import('./views/SyslogsView.vue'),
    meta: { title: '系统日志', navGroup: 'system', auth: true },
  },
  {
    path: '/integrations',
    name: 'integrations',
    component: () => import('./views/IntegrationsView.vue'),
    meta: { title: '外部集成', navGroup: 'system', auth: true },
  },
  {
    path: '/config',
    name: 'config',
    component: () => import('./views/ConfigView.vue'),
    meta: { title: '系统配置', navGroup: 'system', auth: true },
  },
  {
    path: '/design',
    name: 'design',
    component: () => import('./views/DesignView.vue'),
    meta: { title: '设计规范', navGroup: 'design', auth: true },
  },
  // 旧路由重定向（保持既有书签/入口可用）
  { path: '/dashboard', redirect: '/overview' },
  { path: '/telemetry', redirect: '/data' },
  { path: '/collectors', redirect: '/instances' },
  { path: '/lua', redirect: '/scripts' },
  { path: '/diagnostics', redirect: '/syslogs' },
  {
    path: '/:pathMatch(.*)*',
    name: 'notFound',
    component: () => import('./views/NotFoundView.vue'),
    meta: { title: '页面不存在' },
  },
]

export const router = createRouter({
  // 跟随构建基址：默认 `/`；iot-fleet 单域名控制台构建为 `/console/`
  history: createWebHistory(import.meta.env.BASE_URL),
  routes: appRoutes,
})

/** 鉴权守卫（AUV2-T4）：会话镜像 token 判定；未登录带 redirect 回跳，已登录访问 /login 回首页。 */
export function hasSession(): boolean {
  return !!safeGet('webhmi_token')
}

router.beforeEach((to) => {
  if (to.meta.auth && !hasSession()) {
    return { path: '/login', query: { redirect: to.fullPath } }
  }
  if (to.path === '/login' && hasSession()) return { path: '/overview' }
  return true
})
