// frontend-v2/src/lib/realtimeModel.test.ts
// FIX2 红→绿起点：SSE 帧 → 视图模型的纯转换（rtdata 合并 cells / packet 行 / state 帧）。
import { describe, expect, it } from 'vitest'
import { applyRtdataToCells, bytesToAscii, packetRow, semanticRow, stripDevPrefix } from './realtimeModel'
import type { CellInfo } from './dataModel'

describe('FIX2 applyRtdataToCells：rtdata 帧 samples → 设备抽屉 cells', () => {
  const cells: Record<string, CellInfo> = {
    flow: { ts: 1700000000, localTime: '10:00:00', value: 1, quality: 'good' },
    total: { ts: 1700000000, localTime: '10:00:00', value: 10, quality: 'bad', reason: 'BadTimeout' },
  }

  it('命中当前设备：更新值/时间戳；quality 缺省 = good（坏质量被好质量帧覆盖）', () => {
    const next = applyRtdataToCells(cells, 'dev1', {
      dev_ids: ['dev1'],
      samples: [{ devid: 'dev1', values: { flow: 2, total: 11, newtag: 3 }, ts: 1700000010 }],
    })
    expect(next.flow.value).toBe(2)
    expect(next.flow.ts).toBe(1700000010)
    expect(next.total.quality).toBe('good')
    expect(next.total.reason).toBeUndefined()
    expect(next.newtag.value).toBe(3)
    expect(next.newtag.localTime).not.toBe('')
  })

  it('values 键带 devid 前缀时去前缀；quality 非 good 时带上 q/reason', () => {
    const next = applyRtdataToCells(cells, 'dev1', {
      samples: [{ devid: 'dev1', values: { 'dev1.flow': 5 }, quality: { 'dev1.flow': { q: 'bad', reason: 'BadTimeout' } }, ts: 1700000020 }],
    })
    expect(next.flow).toMatchObject({ value: 5, quality: 'bad', reason: 'BadTimeout' })
    expect(next['dev1.flow']).toBeUndefined()
  })

  it('其他设备帧不命中 → 原样返回（引用不变）；空帧安全', () => {
    expect(applyRtdataToCells(cells, 'dev1', { samples: [{ devid: 'other', values: { flow: 9 } }] })).toBe(cells)
    expect(applyRtdataToCells(cells, 'dev1', {})).toBe(cells)
    expect(applyRtdataToCells(cells, '', { samples: [{ devid: 'dev1', values: { flow: 9 } }] })).toBe(cells)
  })

  it('stripDevPrefix：仅去 `${devid}.` 前缀', () => {
    expect(stripDevPrefix('dev1.flow', 'dev1')).toBe('flow')
    expect(stripDevPrefix('flow', 'dev1')).toBe('flow')
    expect(stripDevPrefix('dev12.flow', 'dev1')).toBe('dev12.flow')
  })
})

describe('FIX2 packetRow：io_trace 报文 → 表格行（方向/长度/hex/ASCII/时间）', () => {
  it('从 fields {dir,hex} 或裸 message hex 解析长度与 ASCII', () => {
    const row = packetRow({ ts: '2026-12-26T03:00:00Z', fields: { dir: 'TX', hex: '01 03 00 41 7F' } })
    expect(row.dir).toBe('TX')
    expect(row.len).toBe(5)
    expect(row.hex).toBe('01 03 00 41 7F')
    expect(row.ascii).toBe('···A·')
    expect(row.ts).not.toBe('')

    const fromMsg = packetRow({ ts: '2026-12-26T03:00:01Z', message: '01 03 0A' })
    expect(fromMsg.len).toBe(3)
    expect(fromMsg.dir).toBe('—')
  })

  it('bytesToAscii：可打印 ASCII 原样，其他为 ·', () => {
    expect(bytesToAscii(['68', '69', '20', '7E', '00', 'FF'])).toBe('hi ~··')
  })

  it('SEM semanticRow：语义 trace 行（fields.dir + message）→ 方向/内容/时间', () => {
    const row = semanticRow({ ts: '2026-12-27T03:00:00Z', message: 'M_ME_NC_1 cot=spont ca=1 100=220.5', fields: { inst_id: 'i1', dir: 'rx' } })
    expect(row.dir).toBe('RX')
    expect(row.text).toBe('M_ME_NC_1 cot=spont ca=1 100=220.5')
    expect(row.ts).not.toBe('')
    expect(semanticRow({ ts: '2026-12-27T03:00:01Z', message: '连接已建立', fields: { dir: 'evt' } }).dir).toBe('EVT')
    // SSE log 帧：dir 可在顶层
    expect(semanticRow({ ts: '2026-12-27T03:00:02Z', dir: 'tx', message: 'C_IC_NA_1 总召' }).dir).toBe('TX')
  })

  it('截断帧：hex 为纯字节对，len 取 total_len，ascii 末尾带 …；旧版尾标文本被过滤', () => {
    const row = packetRow({ ts: '2026-12-27T00:00:00Z', fields: { dir: 'TX', hex: '01 02 03', total_len: '5000' } })
    expect(row.len).toBe(5000)
    expect(row.hex).toBe('01 02 03')
    expect(row.ascii).toBe('···…')
    expect(row.truncated).toBe(true)

    const viaSse = packetRow({ ts: '2026-12-27T00:00:01Z', dir: 'rx', hex: 'AA BB', total_len: 4097 })
    expect(viaSse.len).toBe(4097)
    expect(viaSse.dir).toBe('RX')
    // 兼容旧 ring buffer 条目：hex 里带 `…(+N bytes)` 文本尾标时不把它当字节
    const legacy = packetRow({ ts: '2026-12-27T00:00:02Z', fields: { dir: 'RX', hex: '01 02 03 …(+100 bytes)' } })
    expect(legacy.len).toBe(3)
    expect(legacy.hex).toBe('01 02 03')
    expect(legacy.truncated).toBe(false)
  })
})
