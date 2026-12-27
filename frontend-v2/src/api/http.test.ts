// frontend-v2/src/api/http.test.ts
// T1 红→绿起点：统一错误归一化（V2B 信封 / 旧纯文本 / 200+status:error / 401 / 超时）。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import {
  ApiError,
  apiFetch,
  apiFetchBlob,
  apiUrl,
  isGatewayDeploy,
  loginPath,
  normalizeError,
  setTokenProvider,
  setUnauthorizedHandler,
} from './http'

const json = (body: unknown, status = 200) =>
  new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  })

describe('normalizeError', () => {
  it('识别统一信封 {error:{code,message,details}} 并保留 details', () => {
    const e = normalizeError(422, {
      error: { code: 'invalid_params', message: 'period 必须为正', details: { field: 'period' } },
    })
    expect(e).toBeInstanceOf(ApiError)
    expect(e.status).toBe(422)
    expect(e.code).toBe('invalid_params')
    expect(e.message).toBe('period 必须为正')
    expect(e.details).toEqual({ field: 'period' })
  })

  it('AUV2：信封内平铺扩展键（如 referenced_by）收进 details（供 409 冲突展示）', () => {
    const e = normalizeError(409, {
      error: { code: 'referenced', message: 'package referenced', referenced_by: ['cx_gas'] },
    })
    expect(e.code).toBe('referenced')
    expect(e.details).toEqual({ referenced_by: ['cx_gas'] })
  })

  it('旧纯文本 body：code 退化为 http_<status>，message 保留原文', () => {
    const e = normalizeError(404, 'instance not running')
    expect(e.code).toBe('http_404')
    expect(e.message).toBe('instance not running')
  })

  it('旧 200 + {status:"error"}：转为错误并取 error 文案', () => {
    const e = normalizeError(200, { status: 'error', error: 'script not found' })
    expect(e.code).toBe('error')
    expect(e.message).toBe('script not found')
  })

  it('无法识别的 JSON：仍给出可行动文案', () => {
    const e = normalizeError(500, { unexpected: true })
    expect(e.code).toBe('http_500')
    expect(e.message).toContain('500')
  })
})

describe('apiFetch', () => {
  const fetchMock = vi.fn()

  beforeEach(() => {
    fetchMock.mockReset()
    vi.stubGlobal('fetch', fetchMock)
    setTokenProvider(() => null)
    setUnauthorizedHandler(null)
  })

  afterEach(() => {
    vi.unstubAllGlobals()
    setTokenProvider(() => null)
    setUnauthorizedHandler(null)
  })

  it('成功响应返回解析后的 JSON，并注入 Bearer 头', async () => {
    setTokenProvider(() => 'jwt-abc')
    fetchMock.mockResolvedValue(json({ status: 'ok', value: 1 }))
    const out = await apiFetch<{ status: string; value: number }>('/sysstatus')
    expect(out).toEqual({ status: 'ok', value: 1 })
    const [url, init] = fetchMock.mock.calls[0]
    expect(url).toBe('/api/v1/sysstatus')
    expect((init.headers as Record<string, string>).Authorization).toBe('Bearer jwt-abc')
  })

  it('对象 body 自动 JSON 序列化；FormData 不设 Content-Type', async () => {
    fetchMock.mockResolvedValue(json({ status: 'ok' }))
    await apiFetch('/inst/set', { method: 'POST', body: { inst_id: 'mb1' } })
    let init = fetchMock.mock.calls[0][1]
    expect(init.headers['Content-Type']).toBe('application/json')
    expect(init.body).toBe('{"inst_id":"mb1"}')

    const fd = new FormData()
    fd.append('file', 'x')
    fetchMock.mockClear()
    fetchMock.mockResolvedValue(json({ status: 'ok' }))
    await apiFetch('/upload', { method: 'POST', body: fd })
    init = fetchMock.mock.calls[0][1]
    expect(init.headers['Content-Type']).toBeUndefined()
    expect(init.body).toBe(fd)
  })

  it('query 参数跳过 undefined/null 并编码', async () => {
    fetchMock.mockResolvedValue(json({}))
    await apiFetch('/alarms', { query: { level: 'error', ack: false, q: 'a b', skip: undefined, nil: null } })
    expect(fetchMock.mock.calls[0][0]).toBe('/api/v1/alarms?level=error&ack=false&q=a+b')
  })

  it('4xx 信封抛 ApiError 且不吞 details', async () => {
    fetchMock.mockResolvedValue(
      json({ error: { code: 'model_exists', message: '模型已存在', details: { model_id: 'm1' } } }, 409),
    )
    const err = (await apiFetch('/devmodel/set', { method: 'POST', body: {} }).catch((e) => e)) as ApiError
    expect(err).toBeInstanceOf(ApiError)
    expect(err.code).toBe('model_exists')
    expect(err.status).toBe(409)
    expect(err.details).toEqual({ model_id: 'm1' })
  })

  it('401 触发未授权回调（由路由层决定跳登录）并抛 unauthorized', async () => {
    const onUnauthorized = vi.fn()
    setUnauthorizedHandler(onUnauthorized)
    fetchMock.mockResolvedValue(new Response('', { status: 401 }))
    const err = (await apiFetch('/sysstatus').catch((e) => e)) as ApiError
    expect(err.code).toBe('unauthorized')
    expect(onUnauthorized).toHaveBeenCalledTimes(1)
  })

  it('超时抛 code=timeout，不冒泡 AbortError', async () => {
    fetchMock.mockImplementation(
      (_url: string, init: RequestInit) =>
        new Promise((_resolve, reject) => {
          init.signal?.addEventListener('abort', () => {
            reject(Object.assign(new Error('aborted'), { name: 'AbortError' }))
          })
        }),
    )
    const err = (await apiFetch('/slow', { timeoutMs: 5 }).catch((e) => e)) as ApiError
    expect(err).toBeInstanceOf(ApiError)
    expect(err.code).toBe('timeout')
  })

  it('204 空响应返回 undefined', async () => {
    fetchMock.mockResolvedValue(new Response(null, { status: 204 }))
    await expect(apiFetch('/alarms?key=k', { method: 'DELETE' })).resolves.toBeUndefined()
  })
})

describe('FIX4 apiFetchBlob：下载带鉴权与文件名；错误按统一信封归一化', () => {
  it('成功返回 blob + content-disposition 文件名', async () => {
    const calls: string[] = []
    vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
      calls.push(`${(init.headers as Record<string, string> | undefined)?.Authorization}|${url}`)
      return {
        ok: true,
        status: 200,
        headers: new Headers({ 'content-disposition': 'attachment; filename="wm@1.model.json"' }),
        blob: async () => new Blob(['{"model_id":"wm@1"}']),
      } as unknown as Response
    })
    try {
      const r = await apiFetchBlob('/devmodel/wm%401/export', { query: { strip_provenance: true } })
      expect(r.filename).toBe('wm@1.model.json')
      expect(await r.blob.text()).toContain('wm@1')
      expect(calls[0]).toContain('/devmodel/wm%401/export?strip_provenance=true')
    } finally {
      vi.unstubAllGlobals()
    }
  })

  it('失败：JSON 错误信封 → ApiError（code/message）', async () => {
    vi.stubGlobal('fetch', async () => ({
      ok: false,
      status: 404,
      headers: new Headers(),
      text: async () => JSON.stringify({ error: { code: 'not_found', message: '模型不存在' } }),
    }) as unknown as Response)
    try {
      await expect(apiFetchBlob('/devmodel/nope/export')).rejects.toMatchObject({ status: 404, code: 'not_found', message: '模型不存在' })
    } finally {
      vi.unstubAllGlobals()
    }
  })
})

// 2026-12-28 阶段 B 切换实测的两处「只在经 gateway 部署时才坏」：
// ① 默认基址 `/api/v1` 不是 gateway 的反代路由（gateway 只挂 `/api/rsiot`）→ API 拿到 SPA 的 HTML；
// ② 登录请求没有 token，经 gateway 必须走免鉴权入口 `/api/gw/login`。
// 两者都由构建期 `VITE_API_BASE`（frontend-v2/vite.config.ts 的 define）切换，此处用 stubEnv 覆盖两种模式。
describe('gateway 部署差异（VITE_API_BASE）', () => {
  const fetchMock = vi.fn()

  beforeEach(() => {
    fetchMock.mockReset()
    vi.stubGlobal('fetch', fetchMock)
    setTokenProvider(() => null)
    setUnauthorizedHandler(null)
  })

  afterEach(() => {
    vi.unstubAllEnvs()
    vi.unstubAllGlobals()
    setTokenProvider(() => null)
    setUnauthorizedHandler(null)
  })

  it('直连模式（未设 VITE_API_BASE）：登录走 /user/login，端点拼缺省基址 /api/v1', () => {
    vi.stubEnv('VITE_API_BASE', '')
    expect(isGatewayDeploy()).toBe(false)
    expect(loginPath()).toBe('/user/login')
    expect(apiUrl(loginPath())).toBe('/api/v1/user/login')
    expect(apiUrl('/rtdatas', { inst_id: 'x' })).toBe('/api/v1/rtdatas?inst_id=x')
  })

  it('gateway 模式：登录走免鉴权入口 /api/gw/login（不拼基址），其余端点拼 gateway 前缀', () => {
    vi.stubEnv('VITE_API_BASE', '/api/rsiot/api/v1')
    expect(isGatewayDeploy()).toBe(true)
    expect(loginPath()).toBe('/api/gw/login')
    expect(apiUrl(loginPath())).toBe('/api/gw/login')
    expect(apiUrl('/rtdatas')).toBe('/api/rsiot/api/v1/rtdatas')
    expect(apiUrl('/events')).toBe('/api/rsiot/api/v1/events')
  })

  it('基址尾斜杠被规整（apiBase 直接拼 `${path}`）', () => {
    vi.stubEnv('VITE_API_BASE', '/api/rsiot/api/v1/')
    expect(apiUrl('/rtdatas')).toBe('/api/rsiot/api/v1/rtdatas')
  })

  it('gateway 模式下登录请求实际打到 /api/gw/login，且不带 Authorization', async () => {
    vi.stubEnv('VITE_API_BASE', '/api/rsiot/api/v1')
    fetchMock.mockResolvedValue(json({ status: 'ok', token: 't1', user: { user_id: 'admin' } }))
    const r = await apiFetch<{ token?: string }>(loginPath(), {
      method: 'POST',
      body: { user_id: 'admin', pass: 'admin' },
      skipUnauthorized: true,
    })
    expect(r.token).toBe('t1')
    const [url, init] = fetchMock.mock.calls[0] as [string, RequestInit]
    expect(url).toBe('/api/gw/login')
    expect((init.headers as Record<string, string>).Authorization).toBeUndefined()
  })

  it('gateway 模式下普通端点实际打到 /api/rsiot/api/v1/...，并带 Bearer', async () => {
    vi.stubEnv('VITE_API_BASE', '/api/rsiot/api/v1')
    setTokenProvider(() => 'jwt-xyz')
    fetchMock.mockResolvedValue(json({ status: 'ok' }))
    await apiFetch('/inst/roster')
    const [url, init] = fetchMock.mock.calls[0] as [string, RequestInit]
    expect(url).toBe('/api/rsiot/api/v1/inst/roster')
    expect((init.headers as Record<string, string>).Authorization).toBe('Bearer jwt-xyz')
  })

  it('gateway 模式下 apiFetchBlob 同样拼 gateway 前缀（导出模型等下载不走旁路）', async () => {
    vi.stubEnv('VITE_API_BASE', '/api/rsiot/api/v1')
    // duck-typed response（同本文件既有 apiFetchBlob 用例）：真 `new Response(Blob)`
    // 在 CI 的 node/undici 下 .blob() 走 stream 路径，jsdom Blob 无 stream 会抛错。
    fetchMock.mockResolvedValue({
      ok: true,
      status: 200,
      headers: new Headers({ 'content-disposition': 'attachment; filename="m.json"' }),
      blob: async () => new Blob(['{"model_id":"m@1"}']),
    } as unknown as Response)
    await apiFetchBlob('/devmodel/m@1/export')
    expect(fetchMock.mock.calls[0][0]).toBe('/api/rsiot/api/v1/devmodel/m@1/export')
  })
})
