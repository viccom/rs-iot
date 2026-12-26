// frontend-v2/src/lib/realtime.ts
// SSE 封装（AUV2-T8/T5 计划 §3.3）：/api/v1/events 六类帧；断线指数退避；可注入工厂便于测试。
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

export const REALTIME_EVENTS = ['log', 'packet', 'state', 'rtdata', 'alarm', 'integration', 'ack'] as const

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
