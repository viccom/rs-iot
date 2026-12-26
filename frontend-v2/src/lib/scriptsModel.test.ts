// frontend-v2/src/lib/scriptsModel.test.ts
import { describe, expect, it } from 'vitest'
import { TEMPLATE_BODIES, parseRole, sortVersions, validateMessage } from './scriptsModel'

describe('parseRole：-- @role 头部声明', () => {
  it('识别 collector/transform/mqtt-north；无声明返回空', () => {
    expect(parseRole('-- @role collector\nfunction collect() end')).toBe('collector')
    expect(parseRole('-- @role transform')).toBe('transform')
    expect(parseRole('-- @role mqtt-north')).toBe('mqtt-north')
    expect(parseRole('-- nothing')).toBe('')
  })
})

describe('TEMPLATE_BODIES：模板骨架', () => {
  it('collector 带 @role 与 collect()；transform 带 on_rtdata；north 带 auth/up', () => {
    expect(TEMPLATE_BODIES.collector).toContain('-- @role collector')
    expect(TEMPLATE_BODIES.collector).toContain('function collect(')
    expect(TEMPLATE_BODIES.transform).toContain('-- @role transform')
    expect(TEMPLATE_BODIES.transform).toContain('function on_rtdata(')
    expect(TEMPLATE_BODIES.north).toContain('-- @role mqtt-north')
    expect(TEMPLATE_BODIES.north).toContain('function auth(')
    expect(TEMPLATE_BODIES.north).toContain('function up(')
    expect(TEMPLATE_BODIES.blank).toContain('-- @role')
  })
})

describe('sortVersions / validateMessage', () => {
  it('版本按 ts 降序；校验错误文案带行号', () => {
    const vs = sortVersions([{ ts: 1, size: 10 }, { ts: 3, size: 12 }, { ts: 2, size: 11 }])
    expect(vs.map((v) => v.ts)).toEqual([3, 2, 1])
    expect(validateMessage([{ line: 4, message: "unexpected symbol near ','" }])).toBe("第 4 行：unexpected symbol near ','")
    expect(validateMessage([])).toBe('')
  })
})
