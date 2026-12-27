// frontend-v2/src/lib/session.test.ts
// T4 红→绿起点：401 统一处理——清会话镜像并跳 /login?redirect=<当前路径>。
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createMemoryHistory, createRouter } from 'vue-router'
import { redirectToLogin, safeRedirectPath, bootstrapCookieSession } from './session'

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

describe('bootstrapCookieSession（旧会话自愈）', () => {
  beforeEach(() => {
    localStorage.clear()
    vi.unstubAllGlobals()
  })

  it('有镜像才带 Bearer 调 /user/session，成功返回 true', async () => {
    localStorage.setItem('webhmi_token', 'mirror-jwt')
    const fetchMock = vi.fn(async () => new Response('{"status":"ok"}', { status: 200 }))
    vi.stubGlobal('fetch', fetchMock)
    expect(await bootstrapCookieSession()).toBe(true)
    const [url, init] = fetchMock.mock.calls[0] as unknown as [string, RequestInit]
    expect(url).toContain('/user/session')
    expect(init.method).toBe('POST')
    expect(init.credentials).toBe('include')
    expect((init.headers as Record<string, string>).Authorization).toBe('Bearer mirror-jwt')
  })

  it('无镜像不调用；网络失败/非 2xx 返回 false（不据此判定会话失效）', async () => {
    const fetchMock = vi.fn()
    vi.stubGlobal('fetch', fetchMock)
    expect(await bootstrapCookieSession()).toBe(false)
    expect(fetchMock).not.toHaveBeenCalled()

    localStorage.setItem('webhmi_token', 't')
    vi.stubGlobal('fetch', vi.fn(async () => new Response('nope', { status: 401 })))
    expect(await bootstrapCookieSession()).toBe(false)
    vi.stubGlobal('fetch', vi.fn(async () => { throw new Error('network') }))
    expect(await bootstrapCookieSession()).toBe(false)
  })
})
