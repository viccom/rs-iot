// frontend-v2/src/lib/platformEmbed.ts
// iot-fleet 平台嵌入模式（前后端分离）：控制台静态文件由 nginx 类 Web 服务器托管，
// 平台不再改写 index.html 注入 bootstrap。本模块在应用挂载前：
// 1) 从 URL `?cs=`（或 sessionStorage）取每标签页控制台会话令牌；
// 2) 调 `GET /api/v1/console/bootstrap` 换盒子 JWT，写本地会话镜像（webhmi_token/webhmi_user）；
// 3) 给同源 fetch / EventSource 补 `X-Console-Session` / `?cs=`（平台反代凭此鉴权）。
// 非平台嵌入（直连 rs-iot / gateway）时无 `cs`，本模块不生效。
import { TOKEN_KEY, USER_KEY } from './session'
import { safeSet } from './storage'

/** sessionStorage 里保存每标签页控制台会话令牌的键。 */
export const CONSOLE_SESSION_KEY = 'iot_console_session'
const SESSION_HEADER = 'X-Console-Session'
const BOOTSTRAP_PATH = '/api/v1/console/bootstrap'

function sessionGet(key: string): string {
  try {
    if (typeof sessionStorage === 'undefined') return ''
    return sessionStorage.getItem(key) ?? ''
  } catch {
    return ''
  }
}

function sessionSet(key: string, value: string): void {
  try {
    if (typeof sessionStorage !== 'undefined') sessionStorage.setItem(key, value)
  } catch {
    /* 隐私模式忽略 */
  }
}

/** 从查询串取 `cs`；空串表示不是平台嵌入打开。 */
export function queryCs(search: string): string {
  const params = new URLSearchParams(search)
  return (params.get('cs') ?? '').trim()
}

/** 解析控制台会话令牌：URL `?cs=` 优先（并写入 sessionStorage），否则回退 sessionStorage。 */
export function resolveConsoleSession(search?: string): string {
  const source = search ?? (typeof location === 'undefined' ? '' : location.search)
  const fromQuery = queryCs(source)
  if (fromQuery) {
    sessionSet(CONSOLE_SESSION_KEY, fromQuery)
    return fromQuery
  }
  return sessionGet(CONSOLE_SESSION_KEY)
}

/** 把 `cs` 从地址栏移除（令牌已存 sessionStorage，避免留在地址栏/历史里）。 */
function stripCsFromUrl(): void {
  if (typeof history === 'undefined' || typeof location === 'undefined') return
  const params = new URLSearchParams(location.search)
  if (!params.has('cs')) return
  params.delete('cs')
  const query = params.toString()
  history.replaceState(history.state, '', `${location.pathname}${query ? `?${query}` : ''}${location.hash}`)
}

function isSameOrigin(url: string): boolean {
  if (!url.startsWith('http')) return true
  return typeof location !== 'undefined' && url.startsWith(location.origin)
}

/** 同源 fetch 补 `X-Console-Session`（平台反代会话解析：头 > cookie > ?cs=）。 */
function patchFetch(token: string): void {
  const original = window.fetch.bind(window)
  window.fetch = (input: RequestInfo | URL, init?: RequestInit): Promise<Response> => {
    try {
      const isRequest = typeof Request !== 'undefined' && input instanceof Request
      const url =
        typeof input === 'string'
          ? input
          : input instanceof URL
            ? input.href
            : isRequest
              ? (input as Request).url
              : String(input)
      if (isSameOrigin(url)) {
        const headers = new Headers(
          init?.headers ?? (isRequest ? (input as Request).headers : undefined),
        )
        headers.set(SESSION_HEADER, token)
        if (isRequest) {
          return original(new Request(input as Request, { headers }), init)
        }
        return original(input, { ...init, headers })
      }
    } catch {
      /* 任何异常回落到原样请求 */
    }
    return original(input, init)
  }
}

/** EventSource 不能带自定义头 → 包一层把 `cs` 追加到同源 URL（平台代理从 ?cs= 取）。 */
function patchEventSource(token: string): void {
  if (typeof window.EventSource === 'undefined') return
  const Original = window.EventSource
  const Wrapped = function (this: unknown, url: string | URL, config?: EventSourceInit) {
    let target = typeof url === 'string' ? url : url.toString()
    if (isSameOrigin(target)) {
      target += `${target.includes('?') ? '&' : '?'}cs=${encodeURIComponent(token)}`
    }
    return config === undefined ? new Original(target) : new Original(target, config)
  } as unknown as typeof EventSource
  Wrapped.prototype = Original.prototype
  // EventSource 的静态常量在 lib.dom 里是 readonly，这里按运行期可写对象赋值。
  const statics = Wrapped as unknown as { CONNECTING: number; OPEN: number; CLOSED: number }
  statics.CONNECTING = Original.CONNECTING
  statics.OPEN = Original.OPEN
  statics.CLOSED = Original.CLOSED
  window.EventSource = Wrapped
}

async function fetchBootstrap(
  token: string,
): Promise<{ token?: string; username?: string } | null> {
  const res = await fetch(BOOTSTRAP_PATH, {
    headers: { [SESSION_HEADER]: token, Accept: 'application/json' },
  })
  if (!res.ok) return null
  const body = (await res.json()) as { token?: unknown; username?: unknown }
  return {
    token: typeof body.token === 'string' ? body.token : undefined,
    username: typeof body.username === 'string' ? body.username : undefined,
  }
}

/** 初始化平台嵌入（无 `cs` 时直接返回 false，不影响直连/网关部署）。 */
export async function initPlatformEmbed(): Promise<boolean> {
  if (typeof window === 'undefined') return false
  const token = resolveConsoleSession()
  if (!token) return false
  stripCsFromUrl()
  patchFetch(token)
  patchEventSource(token)
  try {
    const boot = await fetchBootstrap(token)
    if (!boot?.token) return false
    safeSet(TOKEN_KEY, boot.token)
    if (boot.username) safeSet(USER_KEY, boot.username)
    return true
  } catch {
    return false
  }
}
