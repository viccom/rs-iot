// frontend-v2/src/lib/schema-values.test.ts
// RV-32：pluginSchemas.ts 头部注释引用的自检（与后端 parse_cfg 默认值同步的锁点）。
import { describe, expect, it } from 'vitest'
import {
  DATASIM_SCHEMA,
  PLUGIN_SCHEMAS,
  SOUTH_APP_CODES,
  defaultAppConfig,
  schemaFor,
  type FieldType,
  type PluginField,
} from './pluginSchemas'

const TYPES: FieldType[] = ['string', 'number', 'bool', 'select', 'string[]']

function checkFields(name: string, fields: PluginField[]) {
  const keys = new Set<string>()
  for (const f of fields) {
    expect(f.key, `${name} key 非空`).toBeTruthy()
    expect(keys.has(f.key), `${name} key 重复: ${f.key}`).toBe(false)
    keys.add(f.key)
    expect(TYPES, `${name}.${f.key} type`).toContain(f.type)
    expect(f.label, `${name}.${f.key} label`).toBeTruthy()
    if (f.type === 'select') {
      expect(Array.isArray(f.options) && f.options.length > 0, `${name}.${f.key} select 需 options`).toBe(true)
      if (f.default !== undefined) expect(f.options, `${name}.${f.key} default 在 options 内`).toContain(f.default)
    }
    if (f.default !== undefined) {
      if (f.type === 'number') expect(Number.isFinite(f.default), `${name}.${f.key} 数字默认值`).toBe(true)
      if (f.type === 'bool') expect(typeof f.default).toBe('boolean')
      if (f.type === 'string' || f.type === 'select') expect(typeof f.default).toBe('string')
    }
  }
}

describe('pluginSchemas 自检（schema-values.test.ts）', () => {
  it('所有内置 schema 字段类型/选项/默认值合法且 key 不重复', () => {
    for (const [name, fields] of Object.entries(PLUGIN_SCHEMAS)) checkFields(name, fields)
    checkFields('dataSim', DATASIM_SCHEMA)
  })

  it('period 单位统一为秒且默认小于 10（历史误标 ms/1000 回归锁）', () => {
    for (const [name, fields] of [...Object.entries(PLUGIN_SCHEMAS), ['dataSim', DATASIM_SCHEMA] as const]) {
      const p = fields.find((f) => f.key === 'period')
      if (!p) continue
      expect(p.label, name).toContain('秒')
      expect(p.label, name).not.toContain('毫秒')
      expect(Number(p.default), name).toBeLessThan(10)
    }
  })

  it('SOUTH_APP_CODES 均有本地或内置 schema', () => {
    for (const code of SOUTH_APP_CODES) expect(schemaFor(code).length, code).toBeGreaterThan(0)
  })

  it('schemaFor 后端优先、dataSim 回退；defaultAppConfig 只填有默认值的字段', () => {
    const remote = { modbusClient: [{ key: 'remote_field', label: '远端', type: 'string' as const, default: 'x' }] }
    expect(schemaFor('modbusClient', remote).map((f) => f.key)).toEqual(['remote_field'])
    expect(schemaFor('unknown')).toEqual([])
    const cfg = defaultAppConfig('modbusClient')
    expect(cfg.kind).toBe('tcp')
    expect(cfg.period).toBe(3)
    expect('endpoint' in cfg).toBe(false)
    expect(defaultAppConfig('dataSim')).toEqual({ period: 3 })
  })
})
