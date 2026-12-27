// frontend-v2/src/api/http.ts
// 统一 HTTP 层（AUV2-T1）：Bearer 注入、query 编码、超时、错误归一化。
// 契约权威：docs/reference/rest-api.md。错误统一为 {code,message,details}；
// 兼容旧端点纯文本 body 与 200+{status:"error"}。
//
// 不 import router/pinia：路由跳转由 setUnauthorizedHandler 注入（T4 接线），
// 保证本模块可在 vitest 中独立单测。
import { safeGet } from '../lib/storage'

export interface ApiErrorMeta {
  [key: string]: unknown
}

export class ApiError extends Error {
  readonly status: number
  readonly code: string
  readonly details?: Record<string, unknown>

  constructor(status: number, code: string, message: string, details?: Record<string, unknown>) {
    super(message)
    this.name = 'ApiError'
    this.status = status
    this.code = code
    this.details = details
  }
}

const STATUS_FALLBACK: Record<number, string> = {
  400: '请求参数有误',
  401: '登录已过期，请重新登录',
  403: '无权访问该资源',
  404: '资源不存在',
  409: '操作冲突：目标资源已存在或被引用',
  422: '请求被拒绝：前置条件不满足',
  500: '服务内部错误',
  502: '上游服务不可达',
  503: '服务暂不可用',
  504: '等待超时',
}

function isRecord(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v)
}

/** 把任意响应体归一化为 ApiError（纯函数，单测直接覆盖）。 */
export function normalizeError(status: number, body: unknown): ApiError {
  if (isRecord(body)) {
    const envelope = body.error
    if (isRecord(envelope)) {
      const code = typeof envelope.code === 'string' && envelope.code ? envelope.code : `http_${status}`
      const message =
        typeof envelope.message === 'string' && envelope.message
          ? envelope.message
          : (STATUS_FALLBACK[status] ?? `HTTP ${status}`)
      // 后端 error_json 把扩展键（referenced_by / conflicts / model_id…）平铺在 error 信封内（无 details 层）：
      // details 优先取显式 details，否则收集信封里除 code/message 之外的扩展键。
      let details: Record<string, unknown> | undefined = isRecord(envelope.details) ? envelope.details : undefined
      if (!details) {
        const extra: Record<string, unknown> = {}
        for (const [k, v] of Object.entries(envelope)) {
          if (k !== 'code' && k !== 'message' && k !== 'details') extra[k] = v
        }
        if (Object.keys(extra).length) details = extra
      }
      return new ApiError(status, code, message, details)
    }
    if (typeof envelope === 'string' && envelope) {
      return new ApiError(status, 'error', envelope)
    }
    // 旧端点：200 + {status:"error", error/message:"..."}
    if (body.status === 'error') {
      const message =
        (typeof body.error === 'string' && body.error) ||
        (typeof body.message === 'string' && body.message) ||
        (STATUS_FALLBACK[status] ?? `HTTP ${status}`)
      return new ApiError(status === 200 ? 200 : status, 'error', message)
    }
  }
  if (typeof body === 'string' && body.trim()) {
    return new ApiError(status, `http_${status}`, body.trim())
  }
  // 无法识别的响应体：给状态码 + 可读兜底，便于用户与排障同时定位。
  const fallback = STATUS_FALLBACK[status]
  return new ApiError(
    status,
    `http_${status}`,
    fallback ? `${fallback}（HTTP ${status}）` : `HTTP ${status}`,
  )
}

type QueryValue = string | number | boolean | undefined | null

export interface ApiRequestOptions extends Omit<RequestInit, 'body' | 'headers'> {
  /** 对象 → JSON；string/FormData/Blob → 原样。 */
  body?: unknown
  headers?: Record<string, string>
  /** 追加到 URL 的查询参数；undefined/null 跳过。 */
  query?: Record<string, QueryValue>
  /** 超时毫秒，默认 15s（SSE 不走本层）。0 表示不设超时。 */
  timeoutMs?: number
  /** 跳过全局 401 处理（登录等"401 是业务结果"的调用）。 */
  skipUnauthorized?: boolean
}

const DEFAULT_TIMEOUT_MS = 15_000
const TOKEN_STORAGE_KEY = 'webhmi_token'

// 默认从 v1 共享会话键读取（同源登录互通）；测试/嵌入方可覆盖。
let tokenProvider: () => string | null = () => {
  // 动态读取避免测试环境在不存在的 window 上初始化；safeGet 处理隐私模式/配额异常。
  return safeGet(TOKEN_STORAGE_KEY)
}
let unauthorizedHandler: ((path: string) => void) | null = null

export function setTokenProvider(fn: () => string | null): void {
  tokenProvider = fn
}

export function setUnauthorizedHandler(fn: ((path: string) => void) | null): void {
  unauthorizedHandler = fn
}

/** 供 SSE 等非 apiFetch 通道在确认 401 后触发统一会话失效处理（清会话并回登录）。 */
export function triggerUnauthorized(path = '/events'): void {
  unauthorizedHandler?.(path)
}

/** API 基址：默认直连 rs-iot `/api/v1`；经 gateway 部署时用 VITE_API_BASE 覆盖。 */
export function apiBase(): string {
  const base = import.meta.env.VITE_API_BASE as string | undefined
  return base && base.length ? base.replace(/\/$/, '') : '/api/v1'
}

/**
 * 是否经 gateway 部署：生产构建设了 `VITE_API_BASE`（`frontend-v2/vite.config.ts` 的 `define`，production 模式默认 `/api/rsiot/api/v1`）。
 * gateway 部署与直连 rs-iot 的差别只有一处——登录入口（见 [`loginPath`]）。
 */
export function isGatewayDeploy(): boolean {
  const base = import.meta.env.VITE_API_BASE as string | undefined
  return Boolean(base && base.length)
}

/**
 * 登录端点：登录请求身上没有 token，必须走免鉴权入口。
 * - 经 gateway：只有 `/api/gw/login` 免 JWT（它转发 rs-iot `/user/login`，响应体与
 *   `Set-Cookie` 原样透传，形状与直连一致）；`${apiBase()}/user/login` 会被 gateway
 *   的鉴权中间件以 401 拦下（2026-12-28 阶段 B 切换实测）。
 * - 直连 rs-iot（dev / 冒烟）：`/user/login` 自身免鉴权。
 */
export function loginPath(): string {
  return isGatewayDeploy() ? '/api/gw/login' : '/user/login'
}

/**
 * 请求 URL：以 `/api/` 开头的 path 是**站点根路径**（gateway 自有端点，如
 * `/api/gw/login`），原样使用；其余是相对 `apiBase()` 的端点路径（如 `/rtdatas`）。
 */
export function apiUrl(path: string, query?: Record<string, QueryValue>): string {
  const rooted = path.startsWith('/api/')
  return `${rooted ? '' : apiBase()}${path}${buildQuery(query)}`
}

export function buildQuery(query?: Record<string, QueryValue>): string {
  if (!query) return ''
  const params = new URLSearchParams()
  for (const [k, v] of Object.entries(query)) {
    if (v === undefined || v === null) continue
    params.append(k, String(v))
  }
  const s = params.toString()
  return s ? `?${s}` : ''
}

function toBodyInit(body: unknown, headers: Record<string, string>): BodyInit | undefined {
  if (body === undefined || body === null) return undefined
  if (typeof body === 'string' || body instanceof FormData || body instanceof Blob) return body
  if (!headers['Content-Type']) headers['Content-Type'] = 'application/json'
  return JSON.stringify(body)
}

interface RequestCtl {
  path: string
  timeoutMs: number
  controller: AbortController
  timedOut: () => boolean
  /** 在响应体读取完成后释放计时器/外部 signal 监听。 */
  release: () => void
}

function beginRequest(path: string, timeoutMs: number, signal?: AbortSignal | null): RequestCtl {
  const controller = new AbortController()
  let timedOut = false
  const timer =
    timeoutMs > 0
      ? setTimeout(() => {
          timedOut = true
          controller.abort()
        }, timeoutMs)
      : null
  const onAbort = () => controller.abort()
  if (signal) {
    if (signal.aborted) controller.abort()
    else signal.addEventListener('abort', onAbort, { once: true })
  }
  return {
    path,
    timeoutMs,
    controller,
    timedOut: () => timedOut,
    release: () => {
      if (timer) clearTimeout(timer)
      signal?.removeEventListener('abort', onAbort)
    },
  }
}

/** 网络/超时/响应体读取异常统一归一（RV-09：计时与归一化覆盖读体阶段）。 */
function mapRequestError(err: unknown, ctl: RequestCtl): never {
  if (err instanceof ApiError) throw err
  if (ctl.timedOut() || (err instanceof Error && err.name === 'AbortError')) {
    throw new ApiError(0, 'timeout', `请求超时（${ctl.timeoutMs}ms）：${ctl.path}`)
  }
  const msg = err instanceof Error ? err.message : String(err)
  throw new ApiError(0, 'network', `网络错误：${msg}`)
}

export async function apiFetch<T = unknown>(
  path: string,
  opts: ApiRequestOptions = {},
): Promise<T> {
  const { body, headers: rawHeaders, query, timeoutMs = DEFAULT_TIMEOUT_MS, signal, skipUnauthorized, ...rest } = opts
  const headers: Record<string, string> = {}
  if (rawHeaders) Object.assign(headers, rawHeaders)
  const token = tokenProvider()
  if (token && !headers.Authorization) headers.Authorization = `Bearer ${token}`
  const payload = toBodyInit(body, headers)
  const url = apiUrl(path, query)
  const ctl = beginRequest(path, timeoutMs, signal)

  try {
    let res: Response
    let text: string
    try {
      res = await fetch(url, { ...rest, headers, body: payload, signal: ctl.controller.signal })
      text = res.status === 204 ? '' : await res.text()
    } catch (err) {
      mapRequestError(err, ctl)
      throw err
    }

    let parsed: unknown = undefined
    if (text) {
      try {
        parsed = JSON.parse(text)
      } catch {
        parsed = text
      }
    }

    if (!res.ok) {
      const err = normalizeError(res.status, parsed)
      if (res.status === 401) {
        if (!skipUnauthorized) unauthorizedHandler?.(path)
        // 401 统一 code=unauthorized（message/details 保留服务端语义，如"密码错误"）
        throw new ApiError(401, 'unauthorized', err.message, err.details)
      }
      throw err
    }
    // 旧端点 200 + status:error
    if (isRecord(parsed) && parsed.status === 'error') throw normalizeError(200, parsed)
    if (res.status === 204) return undefined as T
    return parsed as T
  } finally {
    ctl.release()
  }
}

/** 二进制下载（模型导出 / 脚本打包）：鉴权/超时/错误归一化同 apiFetch；成功返回 Blob + 文件名。 */
export async function apiFetchBlob(
  path: string,
  opts: Omit<ApiRequestOptions, 'skipUnauthorized'> = {},
): Promise<{ blob: Blob; filename: string }> {
  const { body, headers: rawHeaders, query, timeoutMs = DEFAULT_TIMEOUT_MS, signal, ...rest } = opts
  const headers: Record<string, string> = {}
  if (rawHeaders) Object.assign(headers, rawHeaders)
  const token = tokenProvider()
  if (token && !headers.Authorization) headers.Authorization = `Bearer ${token}`
  const payload = toBodyInit(body, headers)
  const url = apiUrl(path, query)
  const ctl = beginRequest(path, timeoutMs, signal)

  try {
    let res: Response
    try {
      res = await fetch(url, { ...rest, headers, body: payload, signal: ctl.controller.signal })
    } catch (err) {
      mapRequestError(err, ctl)
      throw err
    }

    if (!res.ok) {
      let text: string
      try {
        text = await res.text()
      } catch (err) {
        mapRequestError(err, ctl)
        throw err
      }
      let parsed: unknown = text
      if (text) {
        try {
          parsed = JSON.parse(text)
        } catch {
          parsed = text
        }
      }
      const err = normalizeError(res.status, parsed)
      if (res.status === 401) {
        unauthorizedHandler?.(path)
        throw new ApiError(401, 'unauthorized', err.message, err.details)
      }
      throw err
    }
    let blob: Blob
    try {
      blob = await res.blob()
    } catch (err) {
      mapRequestError(err, ctl)
      throw err
    }
    const cd = res.headers?.get?.('content-disposition') ?? ''
    const m = /filename\*?=(?:UTF-8''|")?([^";]+)/i.exec(cd)
    let filename = ''
    if (m) {
      const raw = m[1].replace(/"/g, '').trim()
      try {
        filename = decodeURIComponent(raw)
      } catch {
        filename = raw // RV-26：非法 % 序列不抛错，回退原始文件名
      }
    }
    return { blob, filename }
  } finally {
    ctl.release()
  }
}

/** 浏览器端保存 Blob 为文件。 */
export function saveBlob(blob: Blob, filename: string): void {
  const url = URL.createObjectURL(blob)
  const a = document.createElement('a')
  a.href = url
  a.download = filename
  a.click()
  // RV-26：延迟释放，避免部分浏览器在点击后立即取消下载
  setTimeout(() => URL.revokeObjectURL(url), 1000)
}
