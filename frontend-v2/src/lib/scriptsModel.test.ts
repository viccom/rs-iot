// frontend-v2/src/lib/scriptsModel.test.ts
import { describe, expect, it } from 'vitest'
import { TEMPLATE_BODIES, buildPackageRows, luaInstanceIds, parseRole, roleHint, roleOk, sortVersions, validateMessage } from './scriptsModel'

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

describe('FIX4 roleOk / roleHint：角色必需函数启发式（原型 luaRoleOk）', () => {
  it('collector 需 collect()；transform 需 on_timer() 或 on_rtdata()；mqtt-north 需 auth()+up()', () => {
    expect(roleOk('function collect(ctx) end', 'collector')).toBe(true)
    expect(roleOk('local x=1', 'collector')).toBe(false)
    expect(roleOk('function on_rtdata(ctx, batch) end', 'transform')).toBe(true)
    expect(roleOk('function on_timer(ctx) end', 'transform')).toBe(true)
    expect(roleOk('function auth(ctx) end', 'mqtt-north')).toBe(false)
    expect(roleOk('function auth(ctx) end\nfunction up(ctx) end', 'mqtt-north')).toBe(true)
  })

  it('roleHint：未声明 / 缺函数 / 齐全 三种文案', () => {
    expect(roleHint('-- none')).toEqual({ role: '', ok: false, text: '头部需写 -- @role collector | transform | mqtt-north' })
    const miss = roleHint('-- @role collector\nlocal x = 1')
    expect(miss.ok).toBe(false)
    expect(miss.text).toContain('collect()')
    const ok = roleHint('-- @role transform\nfunction on_rtdata(ctx) end')
    expect(ok).toEqual({ role: 'transform', ok: true, text: '角色必需函数齐全' })
  })
})

describe('RV-17 buildPackageRows：roles 数组保留 roleList（供筛选，不按逗号拆分）', () => {
  it('roles 数组/字符串两种来源都归一为 roleList；模板展示用 join', () => {
    const rows = buildPackageRows([
      { install_name: 'p1', id: 'pub/p1', version: '1.0.0', roles: ['collector', 'transform'], referenced_by: ['inst1'] },
      { install_name: 'p2', id: 'pub/p2', version: '1.0.0', roles: 'mqtt-north' },
      { install_name: 'p3', id: 'pub/p3', version: '1.0.0' },
    ])
    expect(rows[0].roleList).toEqual(['collector', 'transform'])
    expect(rows[0].roles).toBe('collector / transform')
    expect(rows[1].roleList).toEqual(['mqtt-north'])
    expect(rows[2].roleList).toEqual([])
    expect(rows[2].roles).toBe('')
  })
})

describe('FIX6 luaInstanceIds：roster 含无 app_code 的内置 self 不崩溃', () => {
  it('只取 lua* 实例；null/undefined app_code 跳过', () => {
    const roster = [
      { inst_id: 'self' },
      { inst_id: 'mb', app_code: 'modbusClient' },
      { inst_id: 'cx', app_code: 'luaTransform' },
      { inst_id: 'nullcode', app_code: null },
      { inst_id: 'north', app_code: 'luaNorth' },
    ]
    expect(luaInstanceIds(roster)).toEqual(['cx', 'north'])
  })
})
