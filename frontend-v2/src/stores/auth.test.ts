// frontend-v2/src/stores/auth.test.ts
// T4 红→绿起点：登录成功写会话；错误密码抛 ApiError（不触发 401 跳转）。
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { createPinia, setActivePinia } from 'pinia'
import { useAuthStore } from './auth'
import { setUnauthorizedHandler } from '../api/http'

const resp = (body: unknown, status = 200) =>
  new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } })

describe('auth store', () => {
  beforeEach(() => {
    localStorage.clear()
    setActivePinia(createPinia())
    vi.unstubAllGlobals()
  })

  it('登录成功：保存 token + user 镜像', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => resp({ token: 'jwt-1', status: 'ok' })))
    const auth = useAuthStore()
    await auth.login('admin', 'admin')
    expect(auth.token).toBe('jwt-1')
    expect(auth.user).toBe('admin')
    expect(localStorage.getItem('webhmi_token')).toBe('jwt-1')
  })

  it('错误密码：抛 ApiError code=unauthorized，但不触发全局 401 跳转', async () => {
    const onUnauthorized = vi.fn()
    setUnauthorizedHandler(onUnauthorized)
    vi.stubGlobal(
      'fetch',
      vi.fn(async () => resp({ error: { code: 'unauthorized', message: '密码错误' } }, 401)),
    )
    const auth = useAuthStore()
    const err = (await auth.login('admin', 'bad').catch((e) => e)) as { code: string; message: string }
    expect(err.code).toBe('unauthorized')
    expect(err.message).toBe('密码错误')
    expect(onUnauthorized).not.toHaveBeenCalled()
    expect(auth.token).toBe('')
    setUnauthorizedHandler(null)
  })

  it('logout 清本地镜像（服务端失败不阻断）', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => new Response('', { status: 500 })))
    const auth = useAuthStore()
    auth.setAuth('jwt-2', 'admin')
    await auth.logout()
    expect(auth.token).toBe('')
    expect(localStorage.getItem('webhmi_token')).toBeNull()
  })
})
