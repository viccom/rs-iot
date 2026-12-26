// frontend-v2/src/lib/realtime.test.ts
// T8 红→绿起点：SSE 帧解析 + 断线指数退避重连（可注入 EventSource，不依赖真实网络）。
import { afterEach, describe, expect, it, vi } from 'vitest'
import { createEventBus, createRealtime } from './realtime'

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

describe('FIX2 createEventBus：按 kind 分发 + 有订阅才建连/最后一个退订后断开', () => {
  afterEach(() => {
    FakeES.instances = []
  })

  it('订阅后建连；按 kind 分发 JSON；退订到空关闭连接', () => {
    const got: unknown[] = []
    const bus = createEventBus({ url: '/api/v1/events', factory: (url) => new FakeES(url) as unknown as EventSource })
    expect(FakeES.instances).toHaveLength(0)
    const un = bus.subscribe('alarm', (d) => got.push(d))
    expect(FakeES.instances).toHaveLength(1)
    const es = FakeES.instances[0]
    expect(es.listeners.alarm).toBeDefined()
    es.emit('alarm', { kind: 'alarm', action: 'fire', key: 'k1' })
    es.emit('log', { message: 'ignored' })
    expect(got).toEqual([{ kind: 'alarm', action: 'fire', key: 'k1' }])
    expect(bus.active()).toBe(true)
    un()
    expect(es.closed).toBe(true)
    expect(bus.active()).toBe(false)
  })

  it('多订阅共享一条连接；非法 JSON 帧丢弃不影响其他帧；disconnect 清空', () => {
    const a: unknown[] = []
    const b: unknown[] = []
    const bus = createEventBus({ factory: (url) => new FakeES(url) as unknown as EventSource })
    const un1 = bus.subscribe('state', (d) => a.push(d))
    const un2 = bus.subscribe('state', (d) => b.push(d))
    expect(FakeES.instances).toHaveLength(1)
    const es = FakeES.instances[0]
    es.listeners.state({ data: 'not-json' } as MessageEvent)
    es.emit('state', { kind: 'state', inst_id: 'i1', state: 'stopped' })
    expect(a).toHaveLength(1)
    expect(b).toHaveLength(1)
    un1()
    expect(es.closed).toBe(false)
    un2()
    expect(es.closed).toBe(true)
    // 同一订阅重复退订幂等；重新订阅能再建连
    un2()
    const un3 = bus.subscribe('log', () => {})
    expect(FakeES.instances).toHaveLength(2)
    bus.disconnect()
    expect(FakeES.instances[1].closed).toBe(true)
    un3()
  })
})
