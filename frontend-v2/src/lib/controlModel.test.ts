// frontend-v2/src/lib/controlModel.test.ts
import { describe, expect, it } from 'vitest'
import {
  TEMPLATES,
  allTags,
  buildWriteCommand,
  outcomeText,
  parseWriteValue,
  validatePayload,
  writableTags,
} from './controlModel'

describe('writableTags：只列 rw=rw 的点', () => {
  it('过滤只读点', () => {
    const tags = { 'devA.sp': { rw: 'rw' }, 'devA.temp': { rw: 'r' }, 'devA.raw': {} }
    expect(writableTags(tags, 'devA')).toEqual(['sp'])
  })
})

describe('buildWriteCommand：命令形状（data 为 JSON 文本）', () => {
  it('write 命令含 instance/devid/cmd/data/ack', () => {
    const cmd = buildWriteCommand({ instance: 'mb1', devid: 'devA', tag: 'flow_set', value: 12.5, ack: true })
    expect(cmd.instance).toBe('mb1')
    expect(cmd.devid).toBe('devA')
    expect(cmd.cmd).toBe('write')
    expect(cmd.ack).toBe(true)
    expect(JSON.parse(cmd.data)).toEqual({ tag: 'flow_set', value: 12.5 })
  })
})

describe('validatePayload：JSON 合法性提示', () => {
  it('合法对象/数组通过；语法错误给可读错误', () => {
    expect(validatePayload('{"watchdog":7}')).toEqual({ ok: true, value: { watchdog: 7 } })
    expect(validatePayload('[1,2]')).toEqual({ ok: true, value: [1, 2] })
    const bad = validatePayload('{oops')
    expect(bad.ok).toBe(false)
    if (!bad.ok) expect(bad.error).toContain('JSON')
  })
})

describe('outcomeText：command/send 回执口径', () => {
  it('200/422/503/504/404 文案', () => {
    expect(outcomeText(200, true)).toBe('成功（已收到写回执）')
    expect(outcomeText(200, false)).toBe('已投递（该实例不声明回执）')
    expect(outcomeText(422)).toBe('明确失败：插件拒绝写入')
    expect(outcomeText(503)).toBe('实例未运行或已停止')
    expect(outcomeText(504)).toBe('等待回执超时（12s）')
    expect(outcomeText(404)).toBe('实例未运行（404）')
  })

  it('FIX3 模板对齐原型：自定义… / write · 写单点 / reset · 复位 / setpoint · 设定值', () => {
    expect(TEMPLATES.map((t) => t.label)).toEqual(['自定义…', 'write · 写单点', 'reset · 复位', 'setpoint · 设定值'])
    const write = TEMPLATES.find((t) => t.id === 'write')!
    expect(JSON.parse(write.payload)).toEqual({ tag: 'flow_set', value: 1 })
    expect(TEMPLATES.find((t) => t.id === 'reset')!.cmd).toBe('reset')
    expect(TEMPLATES.find((t) => t.id === 'setpoint')!.cmd).toBe('setpoint')
  })
})

describe('FIX3 allTags：控制页变量下拉列全部点位，只读点禁用并给原因', () => {
  it('按 devid 过滤，标注 rw 与可写性', () => {
    const tags = { 'dev1.sp': { rw: 'rw' }, 'dev1.flow': { rw: 'r' }, 'dev2.x': { rw: 'rw' } }
    expect(allTags(tags, 'dev1')).toEqual([
      { field: 'flow', rw: 'r', writable: false },
      { field: 'sp', rw: 'rw', writable: true },
    ])
  })
})

describe('RV-03/04 parseWriteValue：写入值统一校验', () => {
  it('空/空白值拦截（不再 Number("") → 0）', () => {
    expect(parseWriteValue('', 'f32')).toEqual({ ok: false, error: '写入值不能为空' })
    expect(parseWriteValue('   ', 'u16')).toEqual({ ok: false, error: '写入值不能为空' })
  })
  it('数值类型：数字解析、非数字拦截、整数范围校验', () => {
    expect(parseWriteValue(' 2.5 ', 'f32')).toEqual({ ok: true, value: 2.5 })
    expect(parseWriteValue('42', 'u16')).toEqual({ ok: true, value: 42 })
    expect(parseWriteValue('abc', 'f32').ok).toBe(false)
    expect(parseWriteValue('70000', 'u16').ok).toBe(false)
    expect(parseWriteValue('-1', 'u16').ok).toBe(false)
    expect(parseWriteValue('1.5', 'u16').ok).toBe(false)
    expect(parseWriteValue('40000', 'i16').ok).toBe(false)
  })
  it('布尔类型：仅 true/false；字符串类型允许任意非空文本', () => {
    expect(parseWriteValue('true', 'bool')).toEqual({ ok: true, value: true })
    expect(parseWriteValue('false')).toEqual({ ok: true, value: false })
    const boolWithCurrent = parseWriteValue('true', '', 'false')
    expect(boolWithCurrent).toEqual({ ok: true, value: true })
    expect(parseWriteValue('1', 'bool').ok).toBe(false)
    expect(parseWriteValue('hello', 'string')).toEqual({ ok: true, value: 'hello' })
  })
})
