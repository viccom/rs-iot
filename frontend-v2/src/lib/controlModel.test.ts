// frontend-v2/src/lib/controlModel.test.ts
import { describe, expect, it } from 'vitest'
import {
  TEMPLATES,
  buildWriteCommand,
  outcomeText,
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
    const cmd = buildWriteCommand({ instance: 'mb1', devid: 'devA', address: 'holding:10:f32:ABCD', value: 12.5, ack: true })
    expect(cmd.instance).toBe('mb1')
    expect(cmd.devid).toBe('devA')
    expect(cmd.cmd).toBe('write')
    expect(cmd.ack).toBe(true)
    expect(JSON.parse(cmd.data)).toEqual({ address: 'holding:10:f32:ABCD', value: 12.5 })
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

  it('模板包含自监控写点示例', () => {
    expect(TEMPLATES.map((t) => t.id)).toContain('watchdog')
    expect(JSON.parse(TEMPLATES[0].payload)).toHaveProperty('watchdog')
  })
})
