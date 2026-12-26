// frontend-v2/src/test/apiMock.ts
// fetch stub + fixtures 装载（AUV2 计划 §6.4）：按 path 前缀返回固定响应，
// 不触网、不依赖真实后端。域测试用 `mockApi({ '/inst/roster': {body} })`。
import { vi } from 'vitest'

export interface MockRoute {
  status?: number
  body?: unknown
  /** 直接返回 Response（优先于 status/body）。 */
  response?: Response
}

export function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  })
}

/**
 * 安装全局 fetch stub。键为 `/api/v1` 之后的路径前缀（如 `/rtdatas`），
 * 取最长匹配；未匹配返回 404 纯文本，便于暴露遗漏的端点。
 */
export function mockApi(routes: Record<string, MockRoute>) {
  const keys = Object.keys(routes).sort((a, b) => b.length - a.length)
  const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    void init
    const url = String(input)
    const path = url.replace(/^https?:\/\/[^/]+/, '').replace(/^\/api\/v1/, '')
    const hit = keys.find((k) => path === k || path.startsWith(k + '?') || path.startsWith(k + '/'))
    if (!hit) return new Response(`no mock for ${path}`, { status: 404 })
    const r = routes[hit]
    if (r.response) return r.response
    return jsonResponse(r.body ?? { status: 'ok' }, r.status ?? 200)
  })
  vi.stubGlobal('fetch', fetchMock)
  return fetchMock
}
