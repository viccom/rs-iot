// frontend-v2/src/lib/platformEmbed.test.ts
// 平台嵌入模式（前后端分离）：?cs= 会话 → bootstrap 换 JWT → 同源 fetch/EventSource 补会话令牌。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { CONSOLE_SESSION_KEY, initPlatformEmbed, queryCs, resolveConsoleSession } from './platformEmbed'

class FakeEventSource {
  static CONNECTING = 0
  static OPEN = 1
  static CLOSED = 2
  static instances: FakeEventSource[] = []
  constructor(public url: string) {
    FakeEventSource.instances.push(this)
  }
  close() {}
}

describe('platformEmbed', () => {
  beforeEach(() => {
    localStorage.clear()
    sessionStorage.clear()
    FakeEventSource.instances = []
    history.replaceState(null, '', '/console/')
  })

  afterEach(() => {
    vi.unstubAllGlobals()
    localStorage.clear()
    sessionStorage.clear()
  })

  it('queryCs / resolveConsoleSession：URL 优先并写入 sessionStorage，空时回退', () => {
    expect(queryCs('?cs=abc')).toBe('abc')
    expect(queryCs('?x=1')).toBe('')
    expect(resolveConsoleSession('?cs=tok-1')).toBe('tok-1')
    expect(sessionStorage.getItem(CONSOLE_SESSION_KEY)).toBe('tok-1')
    expect(resolveConsoleSession('')).toBe('tok-1')
  })

  it('无 cs 时不换票、不 patch（直连/网关部署不受影响）', async () => {
    const fetchMock = vi.fn()
    vi.stubGlobal('fetch', fetchMock)
    expect(await initPlatformEmbed()).toBe(false)
    expect(fetchMock).not.toHaveBeenCalled()
  })

  it('有 cs：调 bootstrap 写会话镜像，并给同源 fetch/EventSource 补令牌，URL 去掉 cs', async () => {
    history.replaceState(null, '', '/console/overview?cs=cs-token&tab=1')
    const fetchMock = vi.fn(async (url: string) => {
      if (String(url).includes('/console/bootstrap')) {
        return new Response(JSON.stringify({ token: 'box-jwt', username: 'admin' }), { status: 200 })
      }
      return new Response('{}', { status: 200 })
    })
    vi.stubGlobal('fetch', fetchMock)
    vi.stubGlobal('EventSource', FakeEventSource)

    expect(await initPlatformEmbed()).toBe(true)
    expect(localStorage.getItem('webhmi_token')).toBe('box-jwt')
    expect(localStorage.getItem('webhmi_user')).toBe('admin')
    expect(location.search).toBe('?tab=1')

    const bootCall = fetchMock.mock.calls[0] as unknown as [string, RequestInit]
    expect(bootCall[0]).toBe('/api/v1/console/bootstrap')
    expect((bootCall[1].headers as Headers).get('X-Console-Session')).toBe('cs-token')

    // 同源 API 请求自动带 X-Console-Session
    await window.fetch('/api/rsiot/api/v1/insts')
    const apiCall = fetchMock.mock.calls[1] as unknown as [string, RequestInit]
    const headers = apiCall[1].headers as Headers
    expect(headers.get('X-Console-Session')).toBe('cs-token')

    // EventSource 同源 URL 追加 cs
    new window.EventSource('/api/rsiot/api/v1/events?types=state')
    expect(FakeEventSource.instances[0].url).toBe('/api/rsiot/api/v1/events?types=state&cs=cs-token')
  })

  it('bootstrap 失败（会话失效）：不写会话镜像，返回 false', async () => {
    sessionStorage.setItem(CONSOLE_SESSION_KEY, 'expired')
    vi.stubGlobal('fetch', vi.fn(async () => new Response('no', { status: 403 })))
    expect(await initPlatformEmbed()).toBe(false)
    expect(localStorage.getItem('webhmi_token')).toBeNull()
  })
})
