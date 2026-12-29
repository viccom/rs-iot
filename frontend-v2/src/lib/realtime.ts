// frontend-v2/src/lib/realtime.ts
// SSE 封装（AUV2-T8/T5 计划 §3.3；FIX2 增事件总线；RV-13）：默认 URL 走 apiBase、onopen 复位退避、重连回调、监听器异常隔离。
import { apiBase } from '../api/http'
import { safeGet } from './storage'
import { TOKEN_KEY } from './session'
export interface RealtimeFrame {
  event: string
  data: string
}

export interface RealtimeOptions {
  url?: string
  onFrame: (frame: RealtimeFrame) => void
  /** 首次连接/断线重连成功后回调（用于补拉断窗内丢失的增量帧）。 */
  onReconnect?: () => void
  /** 连接状态回调（connecting / open / error / idle），供 UI 显示「实时中断」。 */
  onState?: (state: RealtimeConnectionState) => void
  /** 该实例是否承接已有会话（总线因订阅面变化重建时置 true，使首次 open 即触发补拉）。 */
  assumeConnected?: boolean
  /** 测试/嵌入可注入；默认 window.EventSource。 */
  factory?: (url: string) => EventSource
  minDelay?: number
  maxDelay?: number
}

export type RealtimeConnectionState = 'idle' | 'connecting' | 'open' | 'error'

/**
 * EventSource 拿不到 HTTP 状态，onerror 可能是 401（cookie 缺失/失效）也可能是断网/代理故障。
 * 这里用一个短命 fetch 探测 `/events` 响应头：false=明确 401/403，true=响应可建立，null=网络未知。
 * 只在 SSE 进入 error 后有节流地调用，不能让网络抖动误清会话。
 */
export async function probeSseAuth(
  url: string,
  opts: { timeoutMs?: number; fetchImpl?: typeof fetch } = {},
): Promise<boolean | null> {
  const ctl = new AbortController()
  const timeoutMs = opts.timeoutMs ?? 3000
  const timer = setTimeout(() => ctl.abort(), timeoutMs)
  const fetchImpl = opts.fetchImpl ?? fetch
  try {
    const res = await fetchImpl(url, {
      method: 'GET',
      credentials: 'include',
      headers: { Accept: 'text/event-stream' },
      signal: ctl.signal,
    })
    const unauthorized = res.status === 401 || res.status === 403
    ctl.abort()
    return unauthorized ? false : true
  } catch {
    return null
  } finally {
    clearTimeout(timer)
  }
}

export interface RealtimeHandle {
  close: () => void
}

/**
 * 后端 `/api/v1/events` 实际推送的 kind（`src/event_bus.rs` EventPayload，serde tag="kind" lowercase）：
 * log / packet / state / rtdata / alarm / screen / integration。
 * 注意：告警确认（ack）是 `alarm` 帧的 `action: "ack"`，不是独立 kind；`screen` 属 HMI 组态（管理台忽略）。
 */
export const REALTIME_EVENTS = ['log', 'packet', 'state', 'rtdata', 'alarm', 'screen', 'integration'] as const

export function createRealtime(opts: RealtimeOptions): RealtimeHandle {
  const url = opts.url ?? `${apiBase()}/events`
  const make = opts.factory ?? ((u: string) => new EventSource(u))
  const min = opts.minDelay ?? 1000
  const max = opts.maxDelay ?? 30000
  let delay = min
  let timer: ReturnType<typeof setTimeout> | null = null
  let closed = false
  let es: EventSource | null = null
  // 跨「重建连接」保留：kind 集合变化时总线会重建实例，但仍应视为同一会话——
  // 第二次 open 起就要通知上层补拉断窗增量（否则重建窗口内丢帧无人补）。
  let connectedOnce = opts.assumeConnected ?? false

  function connect() {
    if (closed) return
    opts.onState?.('connecting')
    es = make(url)
    for (const type of REALTIME_EVENTS) {
      es.addEventListener(type, (e) => {
        const ev = e as MessageEvent
        opts.onFrame({ event: type, data: String(ev.data ?? '') })
      })
    }
    es.onopen = () => {
      // RV-13：连接成功后复位退避；重连成功通知上层补拉断窗增量
      opts.onState?.('open')
      delay = min
      if (connectedOnce) opts.onReconnect?.()
      connectedOnce = true
    }
    es.onerror = () => {
      if (closed) return
      opts.onState?.('error')
      es?.close()
      es = null
      timer = setTimeout(() => {
        delay = Math.min(delay * 2, max)
        connect()
      }, delay)
    }
  }

  connect()

  return {
    close() {
      closed = true
      if (timer) clearTimeout(timer)
      es?.close()
      es = null
    },
  }
}

/** 事件总线订阅回调（data 已解析 JSON）。 */
export type RealtimeHandler = (data: unknown) => void

export interface RealtimeBusOptions {
  url?: string
  factory?: (url: string) => EventSource
  minDelay?: number
  maxDelay?: number
  /** 底层 SSE 重连成功后回调（总线内部先清空，再由上层补拉）。 */
  onReconnect?: () => void
  /** 连接状态回调（无订阅者时为 idle）。 */
  onState?: (state: RealtimeConnectionState) => void
}

export interface RealtimeBus {
  /** 订阅某类帧（返回退订函数）：首个订阅才建连，最后一个退订后断开。 */
  subscribe: (kind: string, fn: RealtimeHandler) => () => void
  /** 清空订阅并断开连接。 */
  disconnect: () => void
  /** 当前是否持有连接（测试/UI 指示用）。 */
  active: () => boolean
}

/** 按 kind 分发的事件总线（单一 EventSource，订阅计数）。 */
export function createEventBus(opts: RealtimeBusOptions = {}): RealtimeBus {
  const handlers = new Map<string, Set<RealtimeHandler>>()
  let rt: RealtimeHandle | null = null
  let currentTypes = ''
  // 曾连上过一次（含被重建的旧实例）→ 重建时告诉新实例这是续连，首帧 open 即补拉。
  let everConnected = false

  /** 后端支持 `?types=log,packet,state`；只订阅当前有监听者的 kind，避免全量帧。 */
  function typesParam(): string {
    return [...handlers.entries()]
      .filter(([, set]) => set.size > 0)
      .map(([kind]) => kind)
      .sort() // 归一化顺序：避免移除后再加同一 kind 造成 types 串变化而误重建
      .join(',')
  }
  function urlWithTypes(): string {
    const base = opts.url ?? `${apiBase()}/events`
    const types = typesParam()
    let url = types ? `${base}${base.includes('?') ? '&' : '?'}types=${types}` : base
    // 跨站部署兜底（rsiot-desktop 桌面壳：外壳在 tauri.localhost、iframe 在 127.0.0.1，
    // login 的 Set-Cookie 是跨站响应、SameSite=Lax 下被浏览器丢弃 → iframe 同源 SSE 也无
    // cookie → 401「实时中断」）。EventSource 不能设 header，故把镜像 token 放进 `?token=`：
    // rsiot-desktop 宿主 proxy 转成 Authorization，rs-iot 核心认 Bearer；同浏览器直连时被忽略。
    const token = safeGet(TOKEN_KEY)
    if (token) url += `${url.includes('?') ? '&' : '?'}token=${encodeURIComponent(token)}`
    return url
  }

  function open() {
    const types = typesParam()
    if (!types) {
      close()
      return
    }
    if (rt && currentTypes === types) return
    // 订阅 kind 集合变化：重建连接（旧连接立即关闭，新连接走 onopen → onReconnect）
    rt?.close()
    rt = null
    currentTypes = types
    rt = createRealtime({
      url: urlWithTypes(),
      factory: opts.factory,
      minDelay: opts.minDelay,
      maxDelay: opts.maxDelay,
      onReconnect: opts.onReconnect,
      assumeConnected: everConnected,
      onState: (s) => {
        if (s === 'open') everConnected = true
        opts.onState?.(s)
      },
      onFrame: (f) => {
        const set = handlers.get(f.event)
        if (!set || set.size === 0) return
        let data: unknown
        try {
          data = JSON.parse(f.data)
        } catch {
          return
        }
        for (const fn of [...set]) {
          try {
            fn(data)
          } catch (e) {
            // RV-25：单个监听器异常不阻断同帧其他订阅者
            console.error('[realtime] handler error', f.event, e)
          }
        }
      },
    })
  }

  function close() {
    rt?.close()
    rt = null
    currentTypes = ''
    opts.onState?.('idle')
  }

  function subscribe(kind: string, fn: RealtimeHandler): () => void {
    let set = handlers.get(kind)
    if (!set) {
      set = new Set()
      handlers.set(kind, set)
    }
    set.add(fn)
    open()
    let done = false
    return () => {
      if (done) return
      done = true
      const s = handlers.get(kind)
      if (s) {
        s.delete(fn)
        if (s.size === 0) handlers.delete(kind)
      }
      // 退订后 kind 集合可能变化：仍有订阅者则按新集合重连，否则关闭
      open()
    }
  }

  return {
    subscribe,
    disconnect: () => {
      handlers.clear()
      close()
    },
    active: () => rt !== null,
  }
}
