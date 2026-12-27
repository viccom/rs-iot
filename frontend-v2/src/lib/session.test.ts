// frontend-v2/src/lib/session.test.ts
// T4 红→绿起点：401 统一处理——清会话镜像并跳 /login?redirect=<当前路径>。
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createMemoryHistory, createRouter } from 'vue-router'
import { redirectToLogin, safeRedirectPath } from './session'

function makeRouter() {
  return createRouter({
    history: createMemoryHistory(),
    routes: [
      { path: '/login', name: 'login', component: { template: '<div/>' } },
      { path: '/overview', name: 'overview', component: { template: '<div/>' } },
    ],
  })
}

describe('401 → 登录', () => {
  beforeEach(() => localStorage.clear())

  it('清除 token/user 镜像并把来源路径带进 redirect', async () => {
    localStorage.setItem('webhmi_token', 'dead')
    localStorage.setItem('webhmi_user', 'admin')
    const r = makeRouter()
    const push = vi.spyOn(r, 'push')
    await redirectToLogin(r, '/overview')
    expect(localStorage.getItem('webhmi_token')).toBeNull()
    expect(localStorage.getItem('webhmi_user')).toBeNull()
    expect(push).toHaveBeenCalledWith({ path: '/login', query: { redirect: '/overview' } })
  })
})

describe('safeRedirectPath（RV-07）', () => {
  it('仅接受站内绝对路径；拒绝协议相对/外链/登录页回环', () => {
    expect(safeRedirectPath('/overview?tab=1')).toBe('/overview?tab=1')
    expect(safeRedirectPath('//evil.example/x')).toBe('/overview')
    expect(safeRedirectPath('https://evil.example')).toBe('/overview')
    expect(safeRedirectPath('/login?redirect=/x')).toBe('/overview')
    expect(safeRedirectPath(undefined)).toBe('/overview')
    expect(safeRedirectPath('')).toBe('/overview')
  })
})
