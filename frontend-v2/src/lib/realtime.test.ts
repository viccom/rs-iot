// frontend-v2/src/lib/realtime.test.ts
// T8 红→绿起点：SSE 帧解析 + 断线指数退避重连（可注入 EventSource，不依赖真实网络）。
import { afterEach, describe, expect, it, vi } from 'vitest'
import { createEventBus, createRealtime, probeSseAuth } from './realtime'

class FakeES {
  static instances: FakeES[] = []
  onmessage: ((e: MessageEvent) => void) | null = null
  onopen: ((e: Event) => void) | null = null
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
  open() {
    this.onopen?.(new Event('open'))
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

  it('连接状态回调：connecting → open；error 后进入 error', () => {
    const states: string[] = []
    const rt = createRealtime({
      url: '/api/v1/events',
      onFrame: () => {},
      onState: (s) => states.push(s),
      factory: (url) => new FakeES(url) as unknown as EventSource,
    })
    expect(states).toEqual(['connecting'])
    FakeES.instances[0].open()
    expect(states).toEqual(['connecting', 'open'])
    FakeES.instances[0].fail()
    expect(states).toEqual(['connecting', 'open', 'error'])
    rt.close()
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
    expect(es.url).toBe('/api/v1/events?types=alarm')
    expect(es.listeners.alarm).toBeDefined()
    es.emit('alarm', { kind: 'alarm', action: 'fire', key: 'k1' })
    es.emit('log', { message: 'ignored' })
    expect(got).toEqual([{ kind: 'alarm', action: 'fire', key: 'k1' }])
    expect(bus.active()).toBe(true)
    un()
    expect(es.closed).toBe(true)
    expect(bus.active()).toBe(false)
  })

  it('订阅 kind 变化时按新集合重连（?types=state,log → state）', () => {
    const bus = createEventBus({ url: '/api/v1/events', factory: (url) => new FakeES(url) as unknown as EventSource })
    const un1 = bus.subscribe('state', () => {})
    expect(FakeES.instances[0].url).toBe('/api/v1/events?types=state')
    const un2 = bus.subscribe('log', () => {})
    expect(FakeES.instances).toHaveLength(2)
    expect(FakeES.instances[0].closed).toBe(true)
    expect(FakeES.instances[1].url).toBe('/api/v1/events?types=log,state')
    un2()
    expect(FakeES.instances).toHaveLength(3)
    expect(FakeES.instances[1].closed).toBe(true)
    expect(FakeES.instances[2].url).toBe('/api/v1/events?types=state')
    un1()
    expect(FakeES.instances[2].closed).toBe(true)
    expect(bus.active()).toBe(false)
  })

  it('重建连接后首个 open 也触发 onReconnect（补拉断窗增量）', () => {
    const reconnects: number[] = []
    const bus = createEventBus({
      url: '/api/v1/events',
      factory: (url) => new FakeES(url) as unknown as EventSource,
      onReconnect: () => reconnects.push(1),
    })
    const un1 = bus.subscribe('state', () => {})
    FakeES.instances[0].open()
    expect(reconnects).toHaveLength(0) // 首次连上不算「重连」
    const un2 = bus.subscribe('alarm', () => {})
    expect(FakeES.instances).toHaveLength(2)
    FakeES.instances[1].open()
    expect(reconnects).toHaveLength(1) // 订阅面变化重建后的首个 open 应补拉
    un1()
    un2()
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

describe('probeSseAuth：区分 401 与网络抖动', () => {
  const mockFetch = (status: number) =>
    vi.fn(async () => ({ status } as Response)) as unknown as typeof fetch

  it('401/403 → false；200 → true；抛错 → null', async () => {
    expect(await probeSseAuth('/api/v1/events', { fetchImpl: mockFetch(401) })).toBe(false)
    expect(await probeSseAuth('/api/v1/events', { fetchImpl: mockFetch(403) })).toBe(false)
    expect(await probeSseAuth('/api/v1/events', { fetchImpl: mockFetch(200) })).toBe(true)
    expect(await probeSseAuth('/api/v1/events', { fetchImpl: mockFetch(502) })).toBe(true)
    const boom = vi.fn(async () => {
      throw new Error('network')
    }) as unknown as typeof fetch
    expect(await probeSseAuth('/api/v1/events', { fetchImpl: boom })).toBeNull()
  })
})

describe('跨站部署：SSE URL 追加 ?token=（rsiot-desktop 桌面壳兜底）', () => {
  class FakeES2 {
    static instances: FakeES2[] = []
    url: string
    closed = false
    listeners: Record<string, Array<(ev: MessageEvent) => void>> = {}
    constructor(url: string) { this.url = url; FakeES2.instances.push(this) }
    addEventListener(t: string, fn: (ev: MessageEvent) => void) { (this.listeners[t] ??= []).push(fn) }
    close() { this.closed = true }
  }
  it('镜像 token 存在时主体连接 URL 带 token；无 token 时不带', () => {
    localStorage.setItem('webhmi_token', 'tok-abc')
    FakeES2.instances = []
    const bus = createEventBus({ url: '/api/v1/events', factory: (u) => new FakeES2(u) as unknown as EventSource })
    bus.subscribe('alarm', () => {})
    const url = FakeES2.instances[0]?.url ?? ''
    expect(url).toContain('types=alarm')
    expect(url).toContain('token=tok-abc')
    bus.disconnect()
    localStorage.removeItem('webhmi_token')
  })
})
