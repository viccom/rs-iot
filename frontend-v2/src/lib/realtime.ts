// frontend-v2/src/lib/realtime.ts
// SSE 封装（AUV2-T8/T5 计划 §3.3；FIX2 增事件总线）：/api/v1/events 七类帧；断线指数退避；可注入工厂便于测试。
export interface RealtimeFrame {
  event: string
  data: string
}

export interface RealtimeOptions {
  url?: string
  onFrame: (frame: RealtimeFrame) => void
  /** 测试/嵌入可注入；默认 window.EventSource。 */
  factory?: (url: string) => EventSource
  minDelay?: number
  maxDelay?: number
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
  const url = opts.url ?? '/api/v1/events'
  const make = opts.factory ?? ((u: string) => new EventSource(u))
  const min = opts.minDelay ?? 1000
  const max = opts.maxDelay ?? 30000
  let delay = min
  let timer: ReturnType<typeof setTimeout> | null = null
  let closed = false
  let es: EventSource | null = null

  function connect() {
    if (closed) return
    es = make(url)
    for (const type of REALTIME_EVENTS) {
      es.addEventListener(type, (e) => {
        const ev = e as MessageEvent
        opts.onFrame({ event: type, data: String(ev.data ?? '') })
      })
    }
    es.onerror = () => {
      if (closed) return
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

  function open() {
    if (rt) return
    rt = createRealtime({
      url: opts.url ?? '/api/v1/events',
      factory: opts.factory,
      minDelay: opts.minDelay,
      maxDelay: opts.maxDelay,
      onFrame: (f) => {
        const set = handlers.get(f.event)
        if (!set || set.size === 0) return
        let data: unknown
        try {
          data = JSON.parse(f.data)
        } catch {
          return
        }
        for (const fn of [...set]) fn(data)
      },
    })
  }

  function close() {
    rt?.close()
    rt = null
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
      if (handlers.size === 0) close()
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
