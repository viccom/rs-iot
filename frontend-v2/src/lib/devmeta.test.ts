// frontend-v2/src/lib/devmeta.test.ts
// RV-32：devmeta 纯逻辑覆盖（校验/三态合并/平台来源安全/升级候选）。
import { describe, expect, it } from 'vitest'
import {
  baseProps,
  extractParams,
  isValidId,
  latestRevisionModel,
  mergeTagProps,
  modelCodeOf,
  retargetConflicts,
  revisionOf,
  safeSourceUrl,
  triStateText,
  validateDevice,
  validateModel,
  type DeviceEntry,
  type DeviceModel,
  type TagTemplate,
} from './devmeta'

const tag = (name: string, over: Partial<TagTemplate> = {}): TagTemplate => ({
  name,
  data_type: 'f32',
  desc: null,
  unit: null,
  addr: null,
  rw: 'r',
  props: { history: true, deadband: null, desc: null, unit: null },
  ...over,
})

const model = (over: Partial<DeviceModel> = {}): DeviceModel => ({
  model_id: 'wm@1',
  vendor: 'viccom',
  model_no: null,
  category: null,
  desc: null,
  params: ['hbase'],
  tags: [tag('flow', { addr: 'holding:{hbase}:f32:ABCD' })],
  ...over,
})

describe('devmeta 校验与标识', () => {
  it('isValidId / extractParams：拒绝空白与特殊字符；提取 {param}', () => {
    expect(isValidId('dev_wm1')).toBe(true)
    expect(isValidId('a b')).toBe(false)
    expect(isValidId('a.b')).toBe(false)
    expect(isValidId('')).toBe(false)
    expect(extractParams('holding:{hbase}:f32')).toEqual(['hbase'])
    expect(extractParams('ns=2;s=Points/{dev}_{tag}')).toEqual(['dev', 'tag'])
    expect(extractParams('holding:{hbase')).toBeNull()
  })

  it('validateModel：缺参数引用 / tag 重复 / 非法 model_id', () => {
    expect(validateModel(model())).toEqual([])
    expect(validateModel(model({ model_id: 'bad id' }))[0]).toContain('model_id 非法')
    const spec = validateModel(model({ param_specs: { undeclared: { default: '1' } } }))
    expect(spec[0]).toContain('未声明参数')
    const dup = validateModel(model({ tags: [tag('a'), tag('a')] }))
    expect(dup.join(' ')).toContain('重复')
    const badAddr = validateModel(model({ tags: [tag('a', { addr: 'holding:{missing}' })] }))
    expect(badAddr.join(' ')).toContain('未声明参数 {missing}')
    const badBrace = validateModel(model({ tags: [tag('a', { addr: 'holding:{oops' })] }))
    expect(badBrace.join(' ')).toContain('地址模板括号非法')
  })

  it('validateDevice：缺声明参数 / 覆盖未知 tag / devid 非法', () => {
    const m = model()
    const d: DeviceEntry = { devid: 'dev1', model: 'wm@1', params: { hbase: '0' }, overrides: {}, desc: null }
    expect(validateDevice(d, m)).toEqual([])
    expect(validateDevice({ ...d, params: {} }, m).join(' ')).toContain('缺少模型声明参数')
    expect(validateDevice({ ...d, overrides: { nope: {} } }, m).join(' ')).toContain('不在模型 tags')
    expect(validateDevice({ ...d, devid: 'a.b' }, m).join(' ')).toContain('devid 非法')
  })

  it('modelCodeOf / revisionOf / latestRevisionModel', () => {
    expect(modelCodeOf('wm@2')).toBe('wm')
    expect(modelCodeOf('local_m')).toBeNull()
    expect(revisionOf('wm@2')).toBe(2)
    expect(revisionOf('wm@0')).toBeNull()
    expect(revisionOf('wm@x')).toBeNull()
    const models = [model({ model_id: 'wm@1' }), model({ model_id: 'wm@3' }), model({ model_id: 'wm@2' }), model({ model_id: 'pm@9' })]
    expect(latestRevisionModel(models, 'wm@1')?.model_id).toBe('wm@3')
    expect(latestRevisionModel(models, 'local')).toBeNull()
  })

  it('safeSourceUrl 只放行 http(s)；retargetConflicts 汇总每台冲突', () => {
    expect(safeSourceUrl({ ...model(), provenance: { source_url: 'https://dmp.example/m/1' } as never })).toBe('https://dmp.example/m/1')
    expect(safeSourceUrl({ ...model(), provenance: { source_url: 'javascript:alert(1)' } as never })).toBeNull()
    expect(safeSourceUrl(model())).toBeNull()
    const target = model({ params: [], tags: [] })
    expect(retargetConflicts([{ devid: 'd1', model: 'wm@1', params: { hbase: '0' }, overrides: {}, desc: null }], target)).toEqual([])
    expect(retargetConflicts([{ devid: 'bad id', model: 'wm@1', params: {}, overrides: { nope: {} }, desc: null }], target).map((c) => c.reason)).toEqual([
      'devid 非法（非空，不含空白与 . * { } ,）',
      '覆盖的 tag「nope」不在模型 tags',
    ])
  })
})

describe('devmeta 三态合并 / 展示', () => {
  it('mergeTagProps：override 覆盖 history/deadband；null deadband 显式关；desc 空串清除', () => {
    const base = { history: true, deadband: 0.5, desc: 'd', unit: 'u', owner_inst: 'i' }
    expect(mergeTagProps(base, undefined)).toEqual(base)
    expect(mergeTagProps(base, { deadband: null, history: false })).toMatchObject({ deadband: null, history: false, desc: 'd', unit: 'u' })
    expect(mergeTagProps(base, { deadband: 2, desc: '', unit: 'kg' })).toMatchObject({ deadband: 2, desc: null, unit: 'kg' })
    expect(mergeTagProps(base, { desc: null, unit: null })).toMatchObject({ desc: 'd', unit: 'u' })
  })

  it('baseProps：顶层 desc/unit 垫底；triStateText 三态文本', () => {
    const bp = baseProps(tag('t', { desc: '顶层', unit: 'm3' }))
    expect(bp.desc).toBe('顶层')
    expect(bp.unit).toBe('m3')
    const own = baseProps(tag('t', { desc: '顶层', unit: 'm3', props: { history: true, deadband: 1, desc: '自有', unit: null } }))
    expect(own.desc).toBe('自有')
    expect(own.unit).toBe('m3')
    expect(triStateText('继承', undefined, '关')).toBe('继承')
    expect(triStateText('继承', null, '关')).toBe('关')
    expect(triStateText('继承', '', '关')).toBe('关')
    expect(triStateText('继承', 0.5, '关')).toBe('0.5')
  })
})
