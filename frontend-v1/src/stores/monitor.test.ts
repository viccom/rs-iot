// frontend/src/stores/monitor.test.ts
import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest'
import { setActivePinia, createPinia } from 'pinia'
import { useMonitorStore } from './monitor'
import { useAuthStore } from './auth'
import type { AlarmEvent, AlarmItem, LogEntry, PacketEntry, StateEvent, RtdataEvent } from '../types'
import { PREVIEW_AUTH_TOKEN } from '../lib/previewSession'

// jsdom 不实现 EventSource，store.start() 内会 new EventSource，测试需提供桩。
class FakeEventSource {
  static last: FakeEventSource | null = null
  static instances: FakeEventSource[] = []
  url: string
  onerror: (() => void) | null = null
  onopen: (() => void) | null = null
  private listeners: Record<string, ((e: { data: string }) => void)[]> = {}
  constructor(url: string) {
    this.url = url
    FakeEventSource.instances.push(this)
    FakeEventSource.last = this
  }
  addEventListener(kind: string, cb: (e: { data: string }) => void) {
    (this.listeners[kind] ||= []).push(cb)
  }
  emit(kind: string, data: unknown) {
    (this.listeners[kind] || []).forEach(cb => cb({ data: JSON.stringify(data) }))
  }
  /** 直发原始 data（不经 JSON.stringify）——测畸形帧专用。 */
  _emit(kind: string, raw: string) {
    (this.listeners[kind] || []).forEach(cb => cb({ data: raw }))
  }
  close() { /* no-op */ }
}

/** fetch 桩（照 secrets.test.ts 同款）：按 URL 前缀路由响应，返回调用记录。
 *  key 需带 gateway 前缀（实际 fetch URL 形如 /api/rsiot/api/v1/...，startsWith 匹配）。 */
function stubFetch(resps: Record<string, { ok: boolean; status: number; body: unknown }>) {
  const calls: { url: string; init?: RequestInit }[] = []
  vi.stubGlobal('fetch', vi.fn(async (url: string, init?: RequestInit) => {
    calls.push({ url, init })
    const r = Object.entries(resps).find(([k]) => url.startsWith(k))?.[1]
    if (!r) throw new Error('unexpected url: ' + url)
    return { ok: r.ok, status: r.status, json: async () => r.body } as unknown as Response
  }))
  return calls
}

describe('monitor store', () => {
  beforeEach(() => {
    setActivePinia(createPinia())
    FakeEventSource.instances = []
    FakeEventSource.last = null
    // jsdom 未装，auth.ts 初始化读 localStorage、setAuth 写 localStorage，提供最小桩。
    const store: Record<string, string> = {}
    ;(globalThis as { localStorage?: Storage }).localStorage = {
      getItem: (k: string) => store[k] ?? null,
      setItem: (k: string, v: string) => { store[k] = v },
      removeItem: (k: string) => { delete store[k] },
      clear: () => { for (const k of Object.keys(store)) delete store[k] },
      key: (i: number) => Object.keys(store)[i] ?? null,
      get length() { return Object.keys(store).length },
    } as Storage
    ;(globalThis as { EventSource?: unknown }).EventSource = FakeEventSource
  })

  it('onLog 攒批 flush：prepend 最新在前 + 截断 500 + 分配稳定 seq', () => {
    // 攒批语义（SSE_FLUSH_MS=400）：入队不即写 logs，定时器到期一次 flush。
    vi.useFakeTimers()
    try {
      const s = useMonitorStore()
      for (let i = 0; i < 510; i++) {
        const e: LogEntry = { ts: String(i), level: 'info', target: 't', message: `m${i}` }
        s.onLog(e)
      }
      expect(s.logs.length).toBe(0) // 未到期不入列
      vi.advanceTimersByTime(400)
      expect(s.logs.length).toBe(500)
      expect(s.logs[0].message).toBe('m509') // 最新在前
      expect(s.logs[0].seq).toBeGreaterThan(0) // v-for 稳定 key
    } finally {
      vi.useRealTimers()
    }
  })

  it('onPacket 攒批 flush：截断 200', () => {
    vi.useFakeTimers()
    try {
      const s = useMonitorStore()
      for (let i = 0; i < 210; i++) {
        const e: PacketEntry = { ts: String(i), dir: 'tx', hex: 'aa', inst_id: 'i' }
        s.onPacket(e)
      }
      expect(s.packets.length).toBe(0)
      vi.advanceTimersByTime(400)
      expect(s.packets.length).toBe(200)
    } finally {
      vi.useRealTimers()
    }
  })

  it('onState updates existing instance state', () => {
    const s = useMonitorStore()
    s.instances = [
      { inst_id: 'i1', app_code: 'modbusClient', host_kind: 'native', state: 'starting', health: null },
    ]
    const e: StateEvent = { inst_id: 'i1', app_code: 'modbusClient', host_kind: 'native', state: 'running', ts: '' }
    s.onState(e)
    expect(s.instances[0].state).toBe('running')
  })

  it('onState adds new instance when unknown', () => {
    const s = useMonitorStore()
    s.onState({ inst_id: 'i2', app_code: 'opcuaClient', host_kind: 'builtin', state: 'running', ts: '' })
    expect(s.instances.length).toBe(1)
    expect(s.instances[0]).toMatchObject({ inst_id: 'i2', state: 'running', health: null })
  })

  it('start 后 30s 告警轮询兜底（复审 P2-2——SSE 丢帧后低频收敛）', async () => {
    vi.useFakeTimers()
    try {
      const auth = useAuthStore()
      auth.setAuth('tok-abc', 'admin')
      // 桩 fetch：alarms 端点返回空清单；计数该 URL 的调用次数。
      let alarmFetches = 0
      const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(async (input) => {
        if (String(input).includes('/alarms')) alarmFetches++
        return new Response('[]', { status: 200 })
      })
      // 照既有 start 测试桩 document（start 末尾注册 visibilitychange）。
      vi.stubGlobal('document', {
        hidden: false,
        addEventListener: () => {},
        removeEventListener: () => {},
      })
      const s = useMonitorStore()
      s.start()
      // start 立即拉一次（登录即拉）。
      expect(alarmFetches).toBe(1)
      // 推进 30s × 2：轮询再拉两次（丢帧兜底闭环；不推进时零额外调用）。
      await vi.advanceTimersByTimeAsync(30_000)
      expect(alarmFetches).toBe(2)
      await vi.advanceTimersByTimeAsync(30_000)
      expect(alarmFetches).toBe(3)
      s.stop()
      await vi.advanceTimersByTimeAsync(60_000)
      // stop 后轮询停：仍为 3（不随 60s 推进增长）。
      expect(alarmFetches).toBe(3)
      fetchSpy.mockRestore()
      vi.unstubAllGlobals()
    } finally {
      vi.useRealTimers()
    }
  })

  it('start wires SSE listeners for rtdata/state (M3: log/packet 改按需订阅)', () => {
    const auth = useAuthStore()
    auth.setAuth('tok-abc', 'admin')
    // 桩 fetch：start() 会立即调 loadInstances/loadInstanceConfigs/loadRtdata/loadSysstatus。
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(async () =>
      new Response('{}', { status: 200 }),
    )
    const docStub = {
      hidden: false,
      addEventListener: () => {},
      removeEventListener: () => {},
    }
    ;(globalThis as unknown as { document: unknown }).document = docStub
    const s = useMonitorStore()
    s.start()
    expect(FakeEventSource.last).not.toBeNull()
    expect(FakeEventSource.last!.url).toContain('/api/rsiot/api/v1/events')
    // 统一会话后 SSE 鉴权走同源 cookie，URL 不再携带 token。
    expect(FakeEventSource.last!.url).not.toContain('token=')
    // M3 改动：start() 只订 rtdata,state（log/packet 移到诊断 Tab 手动订阅）。
    expect(FakeEventSource.last!.url).toContain('types=rtdata,state')
    expect(FakeEventSource.last!.url).not.toContain('log')
    // rtdata 通知分发（Q6：带 samples 直合入 + 去抖补拉兜底）；state 仍联动实例状态。
    const evt: RtdataEvent = { dev_ids: ['devA'], count: 3, ts: 't' }
    expect(() => FakeEventSource.last!.emit('rtdata', evt)).not.toThrow()
    FakeEventSource.last!.emit('state', { inst_id: 'i1', app_code: 'a', host_kind: 'b', state: 'running', ts: 't' })
    expect(s.instances[0]).toMatchObject({ inst_id: 'i1', state: 'running' })
    // start() 不订 log/packet，emit 这两类到 rtdata SSE 不应填充 ring buffer。
    s.stop()
    fetchSpy.mockRestore()
  })

  it('onRtdataNotify 带 samples 直合入 rtdata store（Q6 带值直用），缺 samples 行为不变', () => {
    // 锁的不变量：payload 带 samples 时按 loadRtdata 产物形状合入——cell `[ts, localTime, value]`，
    // field key 对齐后端落库规则（tag 已含 devid 时原样，否则 `${devid}.${tag}`），
    // value 字符串化（对齐 lux cell 的 valStr），localTime 为 "YYYY-MM-DD HH:mm:ss" 本地时间。
    // 缺 samples（旧后端/lagged）：不写 rtdata、不抛错（去抖补拉路径照旧）。
    const s = useMonitorStore()
    const evt: RtdataEvent = {
      dev_ids: ['devA'], count: 2, ts: 't',
      samples: [
        { devid: 'devA', values: { temp: 1.5, ok: true, label: 'x', 'devA.dup': 7 }, ts: 1700000000 },
      ],
    }
    s.onRtdataNotify(evt)
    const dev = s.rtdata['devA']
    expect(dev).toBeTruthy()
    expect(dev['devA.temp']).toEqual([1700000000, expect.any(String), '1.5'])
    expect(dev['devA.ok']).toEqual([1700000000, expect.any(String), 'true'])
    expect(dev['devA.label']).toEqual([1700000000, expect.any(String), 'x'])
    // tag 已含 devid → field 原样（对齐 db::rtdata write_batch 的 field 规则）。
    expect(dev['devA.dup']).toEqual([1700000000, expect.any(String), '7'])
    // localTime 形状 "YYYY-MM-DD HH:mm:ss"（对齐 chrono "%Y-%m-%d %H:%M:%S"）。
    expect(dev['devA.temp'][1]).toMatch(/^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}$/)
    // 缺 samples：不写 rtdata、不抛错。
    const before = JSON.stringify(s.rtdata)
    expect(() => s.onRtdataNotify({ dev_ids: ['devB'], count: 1, ts: 't' })).not.toThrow()
    expect(JSON.stringify(s.rtdata)).toBe(before)
    // samples 空数组：同样不写（空批无意义，与缺失同路径）。
    expect(() => s.onRtdataNotify({ dev_ids: ['devB'], count: 1, ts: 't', samples: [] })).not.toThrow()
    expect(JSON.stringify(s.rtdata)).toBe(before)
    // 旧值保护（复审 P3-1）：SSE 迟到旧事件（ts 旧于现值）不倒退覆盖。
    s.onRtdataNotify({
      dev_ids: ['devA'], count: 1, ts: 't',
      samples: [{ devid: 'devA', values: { temp: 0.1 }, ts: 1699999000 }],
    })
    expect(s.rtdata['devA']['devA.temp'][2]).toBe('1.5')
    // 新值正常覆盖 + localTime 由样本 ts 推导（复审 P3-2：期望值用同 Date 逻辑
    // 推导——不依赖测试机时区，且证明与接收时刻无关：ts 是确定的历史/未来时刻）。
    const ts2 = 1800000000 // 2027 年某确定时刻
    s.onRtdataNotify({
      dev_ids: ['devA'], count: 1, ts: 't',
      samples: [{ devid: 'devA', values: { temp: 2.5 }, ts: ts2 }],
    })
    const d2 = new Date(ts2 * 1000)
    const p2 = (n: number) => String(n).padStart(2, '0')
    const expectLt = `${d2.getFullYear()}-${p2(d2.getMonth() + 1)}-${p2(d2.getDate())} ${p2(d2.getHours())}:${p2(d2.getMinutes())}:${p2(d2.getSeconds())}`
    expect(s.rtdata['devA']['devA.temp']).toEqual([ts2, expectLt, '2.5'])
    s.stop()
  })

  it('onRtdataNotify 带 quality 时 cell 扩为四元组（QLY：仅非 good 写第 4 位）', () => {
    // 锁的不变量：与后端 db::rtdata 四元组同构——cell[3] = [quality, reason?]，
    // good / 缺失 quality 保持三元组；质量与 cell[0] ts 同源（R3 裁决）。
    const s = useMonitorStore()
    s.onRtdataNotify({
      dev_ids: ['devQ'], count: 2, ts: 't',
      samples: [{
        devid: 'devQ',
        values: { temp: 1.5, ok: true, uq: 2.5 },
        ts: 1700000000,
        quality: {
          temp: { q: 'bad', reason: 'BadTimeout' },
          uq: { q: 'uncertain' },
          ok: { q: 'good' },
        },
      }],
    })
    const dev = s.rtdata['devQ']
    expect(dev['devQ.temp']).toEqual([1700000000, expect.any(String), '1.5', ['bad', 'BadTimeout']])
    expect(dev['devQ.uq']).toEqual([1700000000, expect.any(String), '2.5', ['uncertain']])
    // good 不写第 4 位（与后端三元组一致）
    expect(dev['devQ.ok']).toEqual([1700000000, expect.any(String), 'true'])
    s.stop()
  })

  it('onRtdataNotify null 值（坏质量点）不覆盖有效值，只更新质量位（审查 P0-2）', () => {
    // 锁的不变量：后端坏质量走 RMW 保留旧值（D1），前端 SSE 直合入必须同口径——
    // 用 "null" 覆盖 cell[2] 会让有效值从界面消失；无旧值时不写孤质量。
    const s = useMonitorStore()
    s.onRtdataNotify({
      dev_ids: ['devN'], count: 1, ts: 't',
      samples: [{ devid: 'devN', values: { temp: 1.5 }, ts: 1700000000 }],
    })
    // 坏质量拍：值 null + quality bad → 保留 "1.5" 与旧 ts/时间，追加质量位。
    s.onRtdataNotify({
      dev_ids: ['devN'], count: 1, ts: 't',
      samples: [{
        devid: 'devN',
        values: { temp: null },
        ts: 1700000010,
        quality: { temp: { q: 'bad', reason: 'BadTimeout' } },
      }],
    })
    expect(s.rtdata['devN']['devN.temp']).toEqual([
      1700000000, expect.any(String), '1.5', ['bad', 'BadTimeout'],
    ])
    // 质量恢复 good（值仍 null）→ 清质量位，保留值。
    s.onRtdataNotify({
      dev_ids: ['devN'], count: 1, ts: 't',
      samples: [{ devid: 'devN', values: { temp: null }, ts: 1700000020 }],
    })
    expect(s.rtdata['devN']['devN.temp']).toEqual([1700000000, expect.any(String), '1.5'])
    // 无旧值的坏质量点 → 跳过（不写孤质量 / 不写 "null" 值）。
    s.onRtdataNotify({
      dev_ids: ['devN'], count: 1, ts: 't',
      samples: [{
        devid: 'devN',
        values: { ghost: null },
        ts: 1700000030,
        quality: { ghost: { q: 'bad' } },
      }],
    })
    expect(s.rtdata['devN']['devN.ghost']).toBeUndefined()
    s.stop()
  })

  it('subscribeLog 激活日志 SSE + 初始拉取 logs/recent（M3 按需订阅）', async () => {
    // 锁的不变量：诊断 Tab 调 subscribeLog 后才建日志 SSE + 拉 logs/recent 历史。
    // start() 不再自动订日志——日志 Tab 不激活时 LogStream 永远空（用户要求"默认不激活"）。
    const auth = useAuthStore()
    auth.setAuth('tok', 'admin')
    const fresh: LogEntry[] = [
      { ts: 't2', level: 'info', target: 't', message: 'm2' },
      { ts: 't1', level: 'warn', target: 't', message: 'm1' },
    ]
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(async (input) => {
      const url = String(input)
      if (url.includes('/logs/recent')) return new Response(JSON.stringify(fresh), { status: 200 })
      return new Response('{}', { status: 200 })
    })
    ;(globalThis as unknown as { document: unknown }).document = {
      hidden: false, addEventListener: () => {}, removeEventListener: () => {},
    }
    const s = useMonitorStore()
    s.start()
    // start 不订日志：此时 FakeEventSource.last 是 rtdata SSE，logs 应为空。
    const rtdataSse = FakeEventSource.last
    expect(s.logs.length).toBe(0)
    s.subscribeLog()
    // subscribeLog 建独立日志 SSE（FakeEventSource.last 现在指向它）。
    const logSse = FakeEventSource.last
    expect(logSse).not.toBe(rtdataSse)
    expect(logSse!.url).toContain('types=log,state')
    await new Promise(r => setTimeout(r, 0))
    // logs/recent 被调（subscribeLog 内初始拉历史）。
    expect(s.logs.length).toBe(2)
    expect(s.logs[0].message).toBe('m2')
    // 实时 log 帧入攒批队列；退订时冲刷（防丢尾）——live 应已入列。
    logSse!.emit('log', { ts: 't', level: 'info', target: 't', message: 'live' })
    s.unsubscribeLog()
    expect(s.logs[0].message).toBe('live')
    expect(s.logSubscribed).toBe(false)
    s.stop()
    fetchSpy.mockRestore()
  })

  it('startPacketTrace POST inst/trace 激活当前实例报文采集', async () => {
    const auth = useAuthStore()
    auth.setAuth('tok', 'admin')
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(async () =>
      new Response('{"status":"ok","deadline_ms":123}', { status: 200 }),
    )
    const s = useMonitorStore()
    s.selectInstance('mb-tcp-2002')
    await expect(s.startPacketTrace(60)).resolves.toBe(true)
    // 验证意图：激活请求带正确 method/path/body（对标 routes_trace TraceReq）。
    const call = fetchSpy.mock.calls[0]
    expect(String(call[0])).toBe('/api/rsiot/api/v1/inst/trace')
    const init = call[1] as RequestInit
    expect(init.method).toBe('POST')
    expect(init.headers).toMatchObject({ Authorization: 'Bearer tok', 'Content-Type': 'application/json' })
    const body = JSON.parse(String(init.body))
    expect(body).toEqual({ inst_id: 'mb-tcp-2002', duration_secs: 60 })
    fetchSpy.mockRestore()
  })

  it('startPacketTrace 后端 404（实例未运行）返回 false——调用方据此不启动假倒计时', async () => {
    // 锁的不变量：激活失败必须可被调用方感知（返回 false），否则前端倒计时照跑、
    // 显示"已激活"误导现场排查（假激活 bug）。
    const auth = useAuthStore()
    auth.setAuth('tok', 'admin')
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(async () =>
      new Response('instance not running', { status: 404 }),
    )
    const s = useMonitorStore()
    s.selectInstance('stopped-inst')
    await expect(s.startPacketTrace(60)).resolves.toBe(false)
    fetchSpy.mockRestore()
  })

  it('startPacketTrace 未选实例时不发请求', async () => {
    const auth = useAuthStore()
    auth.setAuth('tok', 'admin')
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(async () =>
      new Response('{}', { status: 200 }),
    )
    const s = useMonitorStore()
    await s.startPacketTrace(60)
    expect(fetchSpy).not.toHaveBeenCalled()
    fetchSpy.mockRestore()
  })

  it('rtdata SSE onerror sets offline（M3: rtdata 断线置离线，轮询兜底数据正确性）', async () => {
    // 锁的不变量：rtdata 通知 SSE 断线 → offline=true（提示用户实时性降级）。
    // 数据正确性靠 2s 轮询兜底，无需断线补拉日志（M3 改动：log 补拉移到 subscribeLog）。
    const auth = useAuthStore()
    auth.setAuth('tok', 'admin')
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(async () =>
      new Response('{}', { status: 200 }),
    )
    ;(globalThis as unknown as { document: unknown }).document = {
      hidden: false, addEventListener: () => {}, removeEventListener: () => {},
    }
    const s = useMonitorStore()
    s.start()
    expect(s.offline).toBe(false)
    FakeEventSource.last!.onerror!()
    expect(s.offline).toBe(true)
    s.stop()
    fetchSpy.mockRestore()
  })

  it('subscribeLog 的 SSE onerror 触发 loadLogsRecent 补拉合并去重', async () => {
    // 锁的不变量：日志 SSE（subscribeLog 建的独立连接）断线 → 补拉 logs/recent 把
    // 断线期间丢的帧补回 logs（去重）。对标 scada.html:945 的断线兜底（现在只在日志订阅激活时）。
    const auth = useAuthStore()
    auth.setAuth('tok', 'admin')
    const existing: LogEntry = { ts: 't1', level: 'info', target: 't', message: 'old' }
    const fresh: LogEntry[] = [
      { ts: 't3', level: 'warn', target: 't', message: 'new2' },
      { ts: 't2', level: 'info', target: 't', message: 'new1' },
      { ts: 't1', level: 'info', target: 't', message: 'old' },  // 重复
    ]
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(async (input) => {
      const url = String(input)
      if (url.includes('/logs/recent')) return new Response(JSON.stringify(fresh), { status: 200 })
      return new Response('{}', { status: 200 })
    })
    ;(globalThis as unknown as { document: unknown }).document = {
      hidden: false, addEventListener: () => {}, removeEventListener: () => {},
    }
    const s = useMonitorStore()
    s.start()
    s.onLog(existing)  // 预置已有日志（验去重）
    s.subscribeLog()
    await new Promise(r => setTimeout(r, 0))
    // subscribeLog 首次拉已合并 fresh（existing 重复不增）。length=3 (old/new1/new2)
    expect(s.logs.length).toBe(3)
    // 模拟日志 SSE 断线：触发 onerror 补拉。
    const logSse = FakeEventSource.last
    logSse!.onerror!()
    await new Promise(r => setTimeout(r, 0))
    // 补拉去重：无新增（fresh 已全合并），仍 3 条。
    expect(s.logs.length).toBe(3)
    expect(s.logs[0].message).toBe('new2')
    s.unsubscribeLog()
    s.stop()
    fetchSpy.mockRestore()
  })

  it('SSE onopen 复位 offline', () => {
    // 重连成功后 onopen 应复位离线状态（与 onerror 配对）。
    const auth = useAuthStore()
    auth.setAuth('tok', 'admin')
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(async () =>
      new Response('{}', { status: 200 }),
    )
    ;(globalThis as unknown as { document: unknown }).document = {
      hidden: false, addEventListener: () => {}, removeEventListener: () => {},
    }
    const s = useMonitorStore()
    s.start()
    s.offline = true  // 模拟先断线
    FakeEventSource.last!.onopen!()
    expect(s.offline).toBe(false)
    s.stop()
    fetchSpy.mockRestore()
  })

  it('selectInstance sets selectedInstance', () => {
    const s = useMonitorStore()
    s.selectInstance('foo')
    expect(s.selectedInstance).toBe('foo')
  })

  it('safe drops malformed SSE frame without throwing', () => {
    // safe() 兑现的不变量：畸形帧（JSON.parse 抛错）被 safe 吞掉，不让异常逸出
    // listener（逸出后该 kind 整类事件不再分发）。锁的是"parse 必须在 safe 内执行"。
    const auth = useAuthStore()
    auth.setAuth('tok', 'admin')
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(async () =>
      new Response('{}', { status: 200 }),
    )
    ;(globalThis as unknown as { document: unknown }).document = {
      hidden: false, addEventListener: () => {}, removeEventListener: () => {},
    }
    const s = useMonitorStore()
    s.start()
    // 模拟畸形帧：直发非 JSON data。
    expect(() => FakeEventSource.last!._emit('log', 'not json')).not.toThrow()
    // 畸形帧被丢，logs 不增长。
    expect(s.logs.length).toBe(0)
    s.stop()
    fetchSpy.mockRestore()
  })

  it('start seeds preview snapshot and skips live connections for preview auth', () => {
    const auth = useAuthStore()
    auth.setAuth(PREVIEW_AUTH_TOKEN, 'preview')
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(async () =>
      new Response('{}', { status: 200 }),
    )
    ;(globalThis as unknown as { document: unknown }).document = {
      hidden: false, addEventListener: () => {}, removeEventListener: () => {},
    }

    const s = useMonitorStore()
    s.start()

    expect(FakeEventSource.last).toBeNull()
    expect(fetchSpy).not.toHaveBeenCalled()
    expect(s.instances.length).toBeGreaterThan(0)
    expect(s.logs.length).toBeGreaterThan(0)
    expect(s.packets.length).toBeGreaterThan(0)
    expect(Object.keys(s.rtdata).length).toBeGreaterThan(0)
    expect(s.offline).toBe(false)
  })

  it('saveInstance POST /inst/set 整包写（后端无单点端点）', async () => {
    // 锁的不变量：保存实例走 POST /inst/set {inst_id, object: <完整 InstConfig>}，
    // 写后重拉配置 + 状态表。
    const auth = useAuthStore()
    auth.setAuth('tok', 'admin')
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(async () =>
      new Response('{"status":"ok"}', { status: 200 }),
    )
    const s = useMonitorStore()
    const cfg = {
      inst_id: 'mb-1', inst_name: '', app_code: 'modbusClient', app_type: 'south' as const,
      auto_start: true, app_config: { kind: 'tcp' }, devices: [], host_kind: 'builtin' as const,
    }
    const ok = await s.saveInstance(cfg)
    expect(ok).toBe(true)
    const call = fetchSpy.mock.calls.find(c => String(c[0]).includes('/inst/set'))
    expect(call).toBeTruthy()
    const init = call![1] as RequestInit
    expect(init.method).toBe('POST')
    const body = JSON.parse(String(init.body))
    expect(body.inst_id).toBe('mb-1')
    expect(body.object.app_code).toBe('modbusClient')
    fetchSpy.mockRestore()
  })

  it('saveInstanceWithError 400 解析统一错误信封（V2B-5）', async () => {
    const auth = useAuthStore()
    auth.setAuth('tok', 'admin')
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(async () =>
      new Response(
        JSON.stringify({ error: { code: 'validation_failed', message: 'invalid instance config: 缺 app_type' } }),
        { status: 400, headers: { 'Content-Type': 'application/json' } },
      ),
    )
    const s = useMonitorStore()
    const err = await s.saveInstanceWithError({
      inst_id: 'bad-1', inst_name: '', app_code: 'dataSim', app_type: 'south',
      auto_start: false, app_config: {}, devices: [], host_kind: 'builtin',
    })
    expect(err).toContain('invalid instance config')
    expect(fetchSpy).toHaveBeenCalledTimes(1)
    fetchSpy.mockRestore()
  })

  it('deleteInstance POST /inst/delete + 重拉', async () => {
    const auth = useAuthStore()
    auth.setAuth('tok', 'admin')
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(async () =>
      new Response('{"status":"ok"}', { status: 200 }),
    )
    const s = useMonitorStore()
    const ok = await s.deleteInstance('mb-1')
    expect(ok).toBe(true)
    const call = fetchSpy.mock.calls.find(c => String(c[0]).includes('/inst/delete'))
    expect(call).toBeTruthy()
    expect(JSON.parse(String((call![1] as RequestInit).body))).toEqual({ inst_id: 'mb-1' })
    fetchSpy.mockRestore()
  })

  it('purge POST /api/v1/purge 携带 scope 参数 + 重拉', async () => {
    // 锁的不变量：清空入口走 POST /purge {scope: "rtdata"|"all"}（后端级联/兜底清理，
    // 保留登录账号），成功后备重拉配置 + 状态表。
    const auth = useAuthStore()
    auth.setAuth('tok', 'admin')
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(async () =>
      new Response('{"status":"purged"}', { status: 200 }),
    )
    const s = useMonitorStore()
    expect(await s.purge('rtdata')).toBe(true)
    expect(await s.purge('all')).toBe(true)
    const rtdataCall = fetchSpy.mock.calls.find(c => String(c[0]).includes('/purge'))
    expect(rtdataCall).toBeTruthy()
    const bodies = fetchSpy.mock.calls
      .filter(c => String(c[0]).includes('/purge'))
      .map(c => JSON.parse(String((c[1] as RequestInit).body)))
    expect(bodies).toContainEqual({ scope: 'rtdata' })
    expect(bodies).toContainEqual({ scope: 'all' })
    fetchSpy.mockRestore()
  })

  it('startInstance/stopInstance 调对应端点', async () => {
    const auth = useAuthStore()
    auth.setAuth('tok', 'admin')
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(async () =>
      new Response('{"status":"ok"}', { status: 200 }),
    )
    const s = useMonitorStore()
    await s.startInstance('mb-1')
    await s.stopInstance('mb-1')
    const startCall = fetchSpy.mock.calls.find(c => String(c[0]).includes('/startinst'))
    const stopCall = fetchSpy.mock.calls.find(c => String(c[0]).includes('/stopinst'))
    expect(startCall).toBeTruthy()
    expect(stopCall).toBeTruthy()
    expect((startCall![1] as RequestInit).method).toBe('POST')
    fetchSpy.mockRestore()
  })

  it('loadRtdata 收到 401 清 token 跳登录（审查 Important 修复：打破无限 401 空转）', async () => {
    // 锁的不变量：token 失效后轮询不再静默 401 空转——handleUnauthorized 清 token
    // 并触发跳转（测试环境无 window，跳转被 typeof 守卫跳过，但 token 清除必须发生）。
    const auth = useAuthStore()
    auth.setAuth('tok-expired', 'admin')
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(async () =>
      new Response('unauthorized', { status: 401 }),
    )
    ;(globalThis as unknown as { document: unknown }).document = {
      hidden: false, addEventListener: () => {}, removeEventListener: () => {},
    }
    const s = useMonitorStore()
    await s.loadRtdata()
    // 401 → token 被清（auth.clear），不再持有失效凭据空转。
    expect(auth.token).toBe('')
    // rtdata 不更新（401 响应不写入）。
    expect(Object.keys(s.rtdata).length).toBe(0)
    s.stop()
    fetchSpy.mockRestore()
  })

  it('loadRtdata 非 401 错误静默（网络抖动不误清 token）', async () => {
    // 边界：只有 401 触发会话失效处理，网络错误/500 保持静默重试语义。
    const auth = useAuthStore()
    auth.setAuth('tok-ok', 'admin')
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(async () =>
      new Response('oops', { status: 500 }),
    )
    const s = useMonitorStore()
    await s.loadRtdata()
    expect(auth.token).toBe('tok-ok')  // 非 401 不清 token
    fetchSpy.mockRestore()
  })

  it('subscribePacket 激活报文 trace + 建 packet SSE（M3 按需）', async () => {
    const auth = useAuthStore()
    auth.setAuth('tok', 'admin')
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(async () =>
      new Response('{"status":"ok","deadline_ms":123}', { status: 200 }),
    )
    ;(globalThis as unknown as { document: unknown }).document = {
      hidden: false, addEventListener: () => {}, removeEventListener: () => {},
    }
    const s = useMonitorStore()
    s.selectInstance('mb-tcp-2002')
    await s.subscribePacket()
    // 先 POST /inst/trace 激活，再建 packet SSE。
    expect(s.packetSubscribed).toBe(true)
    expect(FakeEventSource.last!.url).toContain('types=packet')
    const traceCall = fetchSpy.mock.calls.find(c => String(c[0]).includes('/inst/trace'))
    expect(traceCall).toBeTruthy()
    s.unsubscribePacket()
    expect(s.packetSubscribed).toBe(false)
    fetchSpy.mockRestore()
  })

  // ---- 告警（Q12 最小闭环 T5：SSE alarm 帧收敛 + REST 拉取/手动清除）----

  /** 构造一条 alarm 事件的简写。 */
  function alarmEvt(action: 'fire' | 'clear' | 'ack', key: string, extra: Partial<AlarmEvent> = {}): AlarmEvent {
    return { action, key, level: 'warn', source: 'inst-a', message: `msg-${key}`, ts: `2026-08-21T0${key.length}:00:00+00:00`, ...extra }
  }

  it('start 订 alarm kind，fire 帧直入 alarms（新键 count=1）', () => {
    // 锁的不变量：告警是运维刚需（照 rtdata 面板模式默认订阅）——start() 的 SSE
    // types 含 alarm，fire 帧到达即入清单（新键 count=1——事件不带 count，首见置 1）。
    const auth = useAuthStore()
    auth.setAuth('tok-abc', 'admin')
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(async () =>
      new Response('[]', { status: 200 }),
    )
    ;(globalThis as unknown as { document: unknown }).document = {
      hidden: false, addEventListener: () => {}, removeEventListener: () => {},
    }
    const s = useMonitorStore()
    s.start()
    expect(FakeEventSource.last!.url).toContain('types=rtdata,state,alarm')
    FakeEventSource.last!.emit('alarm', alarmEvt('fire', 'dev1.temp_high', { level: 'error', message: '温度过高' }))
    expect(s.alarms.length).toBe(1)
    expect(s.alarms[0]).toMatchObject({ key: 'dev1.temp_high', level: 'error', source: 'inst-a', count: 1 })
    s.stop()
    fetchSpy.mockRestore()
  })

  it('onAlarm 语义：同键 fire 覆盖保 count 置顶 / clear 移除 / 未知 key clear 无害', () => {
    // 锁的不变量：fire upsert（同 key 替换 level/message/ts，count 保留已见值——宿主
    // count++ 与前端首见=1 同调近似，全量准确值靠 loadAlarms/重连兜底；条目置顶=最新
    // 在前，对齐后端清单 ts 倒序）；clear 移除该 key（含未知 key 无害——幂等）。
    const s = useMonitorStore()
    s.onAlarm(alarmEvt('fire', 'k1'))
    s.onAlarm(alarmEvt('fire', 'k2'))
    expect(s.alarms.map(a => a.key)).toEqual(['k2', 'k1'])  // fire 置顶（最新在前）
    // 同键再 fire：count 保留、message/level 覆盖为本次值、条目置顶。
    s.onAlarm(alarmEvt('fire', 'k1', { level: 'error', message: '升级' }))
    expect(s.alarms.map(a => a.key)).toEqual(['k1', 'k2'])
    expect(s.alarms[0]).toMatchObject({ level: 'error', message: '升级', count: 1 })
    s.onAlarm(alarmEvt('clear', 'k2'))
    expect(s.alarms.map(a => a.key)).toEqual(['k1'])
    // 未知 key clear：幂等无害（宿主 clear_event 恒发帧）。
    expect(() => s.onAlarm(alarmEvt('clear', 'missing'))).not.toThrow()
    expect(s.alarms.map(a => a.key)).toEqual(['k1'])
  })

  it('onAlarm ack 帧（ALM-T4）：只更新确认态，不 upsert/置顶；未知动作忽略', () => {
    // 锁的不变量：新增 ack 动作若被"clear 之外全按 fire"误处理，会把该 key 重新
    // 置顶（面板闪）。正确行为 = 更新 ack_by/ack_ts，不动位置/不动 count；未知动
    // 作（未来扩展）一律忽略。
    const s = useMonitorStore()
    s.onAlarm(alarmEvt('fire', 'k1'))
    s.onAlarm(alarmEvt('fire', 'k2'))
    const before = s.alarms.map(a => a.key)
    s.onAlarm(alarmEvt('ack', 'k1', { ack_by: 'admin', ack_ts: '2026-08-21T09:00:00+00:00' }))
    expect(s.alarms.map(a => a.key)).toEqual(before)  // ack 不置顶
    const k1 = s.alarms.find(a => a.key === 'k1')!
    expect(k1.ack_by).toBe('admin')
    expect(k1.ack_ts).toBe('2026-08-21T09:00:00+00:00')
    // ack 未知 key 无害（不新增条目）。
    s.onAlarm(alarmEvt('ack', 'ghost', { ack_by: 'admin' }))
    expect(s.alarms.find(a => a.key === 'ghost')).toBeUndefined()
    // V2G-G8：fire 帧带 devid → 条目携带设备维度（设备卡片按 devid 聚合告警数）。
    s.onAlarm(alarmEvt('fire', 'd1.temp', { devid: 'd1' }))
    expect(s.alarms.find(a => a.key === 'd1.temp')!.devid).toBe('d1')
    // 不带 devid 的 fire → null（内建系统告警）。
    s.onAlarm(alarmEvt('fire', 'sys.x'))
    expect(s.alarms.find(a => a.key === 'sys.x')!.devid).toBeNull()
  })

  it('loadAlarms GET /alarms 全量替换（旧条目不残留）', async () => {
    // 锁的不变量：全量替换（后端清单是活跃清单的事实源——被外部 REST 清除/其他端
    // 收敛的条目以拉取为准，不做合并）；携带 Bearer 鉴权（照 loadRtdata 模式）。
    const auth = useAuthStore()
    auth.setAuth('tok', 'admin')
    const items: AlarmItem[] = [
      { key: 'b', level: 'warn', source: 'inst-b', message: 'm2', first_ts: '2026-08-21T02:00:00+00:00', ts: '2026-08-21T02:00:00+00:00', count: 3 },
      { key: 'a', level: 'info', source: 'inst-a', message: 'm1', first_ts: '2026-08-21T01:00:00+00:00', ts: '2026-08-21T01:00:00+00:00', count: 1 },
    ]
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(async () =>
      new Response(JSON.stringify(items), { status: 200 }),
    )
    const s = useMonitorStore()
    s.onAlarm(alarmEvt('fire', 'stale-key'))  // 预置旧条目，验证被全量替换
    await s.loadAlarms()
    expect(s.alarms).toEqual(items)
    const call = fetchSpy.mock.calls.find(c => String(c[0]).includes('/api/v1/alarms'))
    expect(String(call![0])).toBe('/api/rsiot/api/v1/alarms')
    expect((call![1] as RequestInit).headers).toMatchObject({ Authorization: 'Bearer tok' })
    fetchSpy.mockRestore()
  })

  it('SSE 重连 onopen 补拉 alarms（断线丢帧兜底收敛）', async () => {
    // 锁的不变量：断线期间丢的 fire/clear 帧在重连成功时经全量拉取收敛（告警无
    // 轮询，onopen 补拉是唯一兜底点——对齐 rtdata 的断线轮询兜底职责）。
    const auth = useAuthStore()
    auth.setAuth('tok', 'admin')
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(async () =>
      new Response('[]', { status: 200 }),
    )
    ;(globalThis as unknown as { document: unknown }).document = {
      hidden: false, addEventListener: () => {}, removeEventListener: () => {},
    }
    const s = useMonitorStore()
    s.start()
    await new Promise(r => setTimeout(r, 0))  // start 首拉落定
    fetchSpy.mockClear()
    FakeEventSource.last!.onopen!()  // 模拟重连成功
    const alarmCall = fetchSpy.mock.calls.find(c => String(c[0]).includes('/api/v1/alarms'))
    expect(alarmCall).toBeTruthy()
    s.stop()
    fetchSpy.mockRestore()
  })

  it('clearAlarm DELETE /alarms?key=，不本地移除（由 SSE Clear 帧收敛）', async () => {
    // 锁的不变量：手动清除走 REST DELETE，本地不乐观移除——后端删除后恒发 Clear
    // 帧，前端经同一 onAlarm 路径收敛（与脚本 clear_event 单一收敛路径，无双路径
    // 状态不一致）；key 走 encodeURIComponent。
    const auth = useAuthStore()
    auth.setAuth('tok', 'admin')
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(async () =>
      new Response('{"status":"ok"}', { status: 200 }),
    )
    const s = useMonitorStore()
    s.onAlarm(alarmEvt('fire', 'dev1.temp_high'))
    expect(await s.clearAlarm('dev1.temp_high')).toBe(true)
    const call = fetchSpy.mock.calls.find(c => String(c[0]).includes('/api/v1/alarms'))
    expect(String(call![0])).toBe(`/api/rsiot/api/v1/alarms?key=${encodeURIComponent('dev1.temp_high')}`)
    const init = call![1] as RequestInit
    expect(init.method).toBe('DELETE')
    expect(init.headers).toMatchObject({ Authorization: 'Bearer tok' })
    // DELETE 成功后本地仍保留（等 SSE Clear 帧移除）。
    expect(s.alarms.length).toBe(1)
    s.onAlarm(alarmEvt('clear', 'dev1.temp_high'))
    expect(s.alarms.length).toBe(0)
    fetchSpy.mockRestore()
  })

  // ---- 写命令下发（command/send 前端面，routes_command.rs §4.7）----

  describe('sendCommand', () => {
    // stubFetch 用 vi.stubGlobal，本 describe 结束即还原，防 fetch 桩泄漏到兄弟测试
    // （其余测试用 vi.spyOn(globalThis,'fetch')，混桩会互相污染）。
    afterEach(() => vi.unstubAllGlobals())

    it('发 POST command/send，body {instance,devid,cmd:"write",data:<字符串化 JSON>}', async () => {
      const calls = stubFetch({ '/api/rsiot/api/v1/command/send': { ok: true, status: 200, body: { status: 'ok' } } })
      const s = useMonitorStore()
      const r = await s.sendCommand('mb-native', 'mbn', '{"address":"holding:10:u16","value":1}')
      expect(r.ok).toBe(true)
      const init = calls[0].init as { method: string; body: string }
      expect(init.method).toBe('POST')
      expect(JSON.parse(init.body)).toEqual({ instance: 'mb-native', devid: 'mbn', cmd: 'write', data: '{"address":"holding:10:u16","value":1}' })
    })

    it('非法 JSON data 前置校验失败，不发请求', async () => {
      const calls = stubFetch({})
      const s = useMonitorStore()
      const r = await s.sendCommand('i', 'd', '{bad json')
      expect(r.ok).toBe(false)
      expect(r.error).toContain('JSON')
      expect(calls.length).toBe(0)
    })
  })
})
