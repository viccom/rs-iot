// frontend-v2/src/lib/realtime.test.ts
// T8 红→绿起点：SSE 帧解析 + 断线指数退避重连（可注入 EventSource，不依赖真实网络）。
import { afterEach, describe, expect, it, vi } from 'vitest'
import { createRealtime } from './realtime'

class FakeES {
  static instances: FakeES[] = []
  onmessage: ((e: MessageEvent) => void) | null = null
  onerror: ((e: Event) => void) | null = null
  listeners: Record<string, (e: MessageEvent) => void> = {}
  closed = false
  constructor(public url: string) {
    FakeES.instances.push(this)
  }
  addEventListener(type: string, fn: (e: MessageEvent) => void) {
    this.listeners[type] = fn
  }
  close() {
    this.closed = true
  }
  emit(type: string, data: unknown) {
    this.listeners[type]?.({ data: JSON.stringify(data) } as MessageEvent)
  }
  fail() {
    this.onerror?.(new Event('error'))
  }
}

describe('createRealtime', () => {
  afterEach(() => {
    FakeES.instances = []
    vi.useRealTimers()
  })

  it('订阅命名事件并转发帧；close 后关闭连接', () => {
    const frames: { event: string; data: unknown }[] = []
    const rt = createRealtime({
      url: '/api/v1/events',
      onFrame: (f) => frames.push({ event: f.event, data: JSON.parse(f.data) }),
      factory: (url) => new FakeES(url) as unknown as EventSource,
    })
    const es = FakeES.instances[0]
    expect(es.url).toBe('/api/v1/events')
    es.emit('log', { message: 'hi' })
    es.emit('alarm', { key: 'k' })
    expect(frames.map((f) => f.event)).toEqual(['log', 'alarm'])
    rt.close()
    expect(es.closed).toBe(true)
  })

  it('error 后按指数退避重连（1s → 2s），封顶 30s', () => {
    vi.useFakeTimers()
    const rt = createRealtime({
      url: '/e',
      onFrame: () => {},
      factory: (url) => new FakeES(url) as unknown as EventSource,
      minDelay: 1000,
      maxDelay: 3000,
    })
    expect(FakeES.instances).toHaveLength(1)
    FakeES.instances[0].fail()
    vi.advanceTimersByTime(1000)
    expect(FakeES.instances).toHaveLength(2)
    FakeES.instances[1].fail()
    vi.advanceTimersByTime(1999)
    expect(FakeES.instances).toHaveLength(2)
    vi.advanceTimersByTime(1)
    expect(FakeES.instances).toHaveLength(3)
    FakeES.instances[2].fail()
    vi.advanceTimersByTime(3000)
    expect(FakeES.instances).toHaveLength(4)
    rt.close()
  })
})
