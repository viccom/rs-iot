// frontend/src/lib/devmeta.test.ts
import { describe, expect, it } from 'vitest'
import {
  extractParams,
  isValidId,
  baseProps,
  isPlatformManaged,
  latestRevisionModel,
  mergeTagProps,
  modelCodeOf,
  retargetConflicts,
  revisionOf,
  safeSourceUrl,
  triStateText,
  validateDevice,
  validateModel,
  type TagTemplate,
  type DeviceEntry,
  type DeviceModel,
  type Provenance,
} from './devmeta'

function model(): DeviceModel {
  return {
    model_id: 'vx_dtz341',
    vendor: null,
    model_no: null,
    category: null,
    desc: null,
    params: ['base'],
    tags: [
      {
        name: 'ua',
        data_type: 'f32',
        desc: 'A相电压',
        unit: 'V',
        addr: 'holding:{base}:f32',
        rw: 'r',
        props: { history: true, deadband: 0.5, desc: null, unit: 'V' },
      },
    ],
  }
}

describe('isValidId（与后端 valid_id 同口径）', () => {
  it('合法：常规/下划线/中文', () => {
    expect(isValidId('vx_dtz341')).toBe(true)
    expect(isValidId('_sys_rsiot')).toBe(true)
    expect(isValidId('总加')).toBe(true)
  })
  it('非法：空/空白/点/星/花括号/逗号', () => {
    expect(isValidId('')).toBe(false)
    expect(isValidId('a b')).toBe(false)
    expect(isValidId('a.b')).toBe(false)
    expect(isValidId('a*b')).toBe(false)
    expect(isValidId('{a}')).toBe(false)
    expect(isValidId('a,b')).toBe(false)
  })
})

describe('extractParams（占位符提取）', () => {
  it('多占位符保序，含偏移语法不干扰', () => {
    expect(extractParams('DB{db}.DBD{base}+4 x{db}')).toEqual(['db', 'base', 'db'])
    expect(extractParams('plain')).toEqual([])
  })
  it('坏括号返 null', () => {
    expect(extractParams('{unclosed')).toBeNull()
    expect(extractParams('{}')).toBeNull()
    expect(extractParams('{a{b}')).toBeNull()
  })
})

describe('validateModel（提交前镜像后端校验）', () => {
  it('合法模型零错误', () => expect(validateModel(model())).toEqual([]))
  it('extra 扩展槽可选：模型级/tag 级携带 extra 不影响校验（透传不丢）', () => {
    const m = model()
    m.extra = { x_asset_category: '动力配电' }
    m.tags[0].extra = { x_scale: 0.1 }
    expect(validateModel(m)).toEqual([])
  })
  it('非法 model_id / 重复 tag / 未声明参数均报', () => {
    const m = model()
    m.model_id = 'bad id'
    m.tags.push({ ...m.tags[0] })
    m.tags[1].addr = 'holding:{other}:f32'
    const errs = validateModel(m)
    expect(errs.some(e => e.includes('model_id'))).toBe(true)
    expect(errs.some(e => e.includes('重复'))).toBe(true)
    expect(errs.some(e => e.includes('未声明参数 {other}'))).toBe(true)
  })
  it('param_specs 键必须属于 params（V2B-1 镜像后端校验）', () => {
    const m = model()
    m.param_specs = { base: { desc: '起始寄存器', default: '0' } }
    expect(validateModel(m)).toEqual([])
    m.param_specs.ghost = { desc: '未声明' }
    expect(validateModel(m).some(e => e.includes('param_specs') && e.includes('{ghost}'))).toBe(true)
  })
})

describe('mergeTagProps（三态合并镜像后端）', () => {
  const tmpl = { history: true, deadband: 0.5, desc: '模板', unit: 'kPa' } as const
  const base = { history: true, deadband: 0.5, desc: '模板' as string | null, unit: 'kPa' as string | null }

  it('无覆盖：全继承', () => {
    expect(mergeTagProps(base, undefined)).toEqual({ ...base })
  })
  it('deadband 三态：继承 / 显式关(null) / 数值覆盖', () => {
    expect(mergeTagProps(base, {}).deadband).toBe(0.5)
    expect(mergeTagProps(base, { deadband: null }).deadband).toBeNull()
    expect(mergeTagProps(base, { deadband: 2 }).deadband).toBe(2)
  })
  it('desc/unit：undefined 继承、空串清除、值覆盖；history 布尔覆盖', () => {
    const m = mergeTagProps(base, { desc: '', unit: 'MPa', history: false })
    expect(m.desc).toBeNull()
    expect(m.unit).toBe('MPa')
    expect(m.history).toBe(false)
  })
  it('desc/unit 的 null=继承（后端 Option<String> None 语义）——仅空串=显式清除', () => {
    // 后端 GET /devreg 对未覆盖的 desc/unit 序列化为 JSON null（=继承模板），
    // 仅空串 Some("") 才是显式清除——null 误判清除会造成对账假漂移+单位列丢失
    // （2026-08-26 浏览器嵌入实测发现）。deadband 的 null 才是显式关（内层 Option）。
    const m = mergeTagProps(base, { desc: null, unit: null })
    expect(m.desc).toBe('模板')
    expect(m.unit).toBe('kPa')
  })
})

describe('validateDevice（params 齐套 + 覆盖 tag 白名单）', () => {
  it('齐套且覆盖合法 tag 零错误', () => {
    const dev: DeviceEntry = {
      devid: 'd1',
      model: 'vx_dtz341',
      params: { base: '100' },
      overrides: { ua: { deadband: 2 } },
      desc: null,
    }
    expect(validateDevice(dev, model())).toEqual([])
  })
  it('缺参 / 未知覆盖 / 非法 devid 均报', () => {
    const dev: DeviceEntry = {
      devid: 'd 1',
      model: 'vx_dtz341',
      params: {},
      overrides: { nope: {} },
      desc: null,
    }
    const errs = validateDevice(dev, model())
    expect(errs.some(e => e.includes('devid'))).toBe(true)
    expect(errs.some(e => e.includes('{base}'))).toBe(true)
    expect(errs.some(e => e.includes('nope'))).toBe(true)
  })
})

describe('triStateText（三态展示）', () => {
  it('undefined=继承 / null=显式关 / 值=覆盖', () => {
    expect(triStateText('继承值', undefined, '—')).toBe('继承值')
    expect(triStateText('继承值', null, '(已关)')).toBe('(已关)')
    expect(triStateText('继承值', 2.5, '—')).toBe('2.5')
    expect(triStateText('继承值', '', '(已清)')).toBe('(已清)')
  })
})

describe('baseProps（模板顶层 unit/desc 垫底，镜像后端 effective_tags）', () => {
  const tmpl = (topUnit: string | null, propsUnit: string | null): TagTemplate => ({
    name: 'ua', data_type: 'f32', desc: '顶层描述', unit: topUnit,
    addr: null, rw: 'r',
    props: { history: false, deadband: null, desc: null, unit: propsUnit },
  })
  it('props 有值优先，顶层垫底', () => {
    expect(baseProps(tmpl('V', 'props 单位')).unit).toBe('props 单位')
    expect(baseProps(tmpl('V', null)).unit).toBe('V')
    expect(baseProps(tmpl(null, null)).unit).toBeNull()
  })
  it('desc 同款垫底', () => {
    expect(baseProps(tmpl(null, null)).desc).toBe('顶层描述')
  })
})

describe('平台托管只读态（P2）', () => {
  const provenance: Provenance = {
    source: 'platform',
    source_id: 'acme-dtz341',
    source_version: '1.4.0',
    source_revision: 3,
    projection: 'rs-iot-edge@3',
    synced_at: 1734835200,
    content_hash: 'sha256:' + 'a'.repeat(64),
    source_url: 'https://platform.example/models/acme-dtz341',
  }

  it('isPlatformManaged：有 provenance 即平台托管（按钮禁用判据）', () => {
    expect(isPlatformManaged(model())).toBe(false)
    expect(isPlatformManaged(null)).toBe(false)
    expect(isPlatformManaged({ ...model(), provenance })).toBe(true)
  })

  it('safeSourceUrl：仅放行 http(s)，拒绝 javascript: 与空值', () => {
    const managed = { ...model(), provenance }
    expect(safeSourceUrl(managed)).toBe(provenance.source_url)
    expect(safeSourceUrl({ ...managed, provenance: { ...provenance, source_url: 'javascript:alert(1)' } })).toBeNull()
    expect(safeSourceUrl({ ...managed, provenance: { ...provenance, source_url: null } })).toBeNull()
    expect(safeSourceUrl(model())).toBeNull()
  })

  it('modelCodeOf / revisionOf：解析 code@revision，非平台形态返回 null', () => {
    expect(modelCodeOf('acme-dtz341@3')).toBe('acme-dtz341')
    expect(revisionOf('acme-dtz341@3')).toBe(3)
    expect(modelCodeOf('vx_dtz341')).toBeNull()
    expect(revisionOf('vx_dtz341')).toBeNull()
    expect(revisionOf('acme@abc')).toBeNull()
    expect(revisionOf('acme@0')).toBeNull()
  })

  it('latestRevisionModel：同 model_code 取最大 revision，忽略其它型号与本地模型', () => {
    const models: DeviceModel[] = [
      { ...model(), model_id: 'acme-dtz341@3' },
      { ...model(), model_id: 'acme-dtz341@10' },
      { ...model(), model_id: 'acme-dtz341@4' },
      { ...model(), model_id: 'acme-other@99' },
      { ...model(), model_id: 'vx_dtz341' },
    ]
    expect(latestRevisionModel(models, 'acme-dtz341@3')?.model_id).toBe('acme-dtz341@10')
    expect(latestRevisionModel(models, 'vx_dtz341')).toBeNull()
  })

  it('retargetConflicts：缺参数 / 未知覆盖均报，兼容设备零冲突', () => {
    const target = model()
    const okDev: DeviceEntry = {
      devid: 'd1', model: 'vx_dtz341', params: { base: '100' }, overrides: {}, desc: null,
    }
    expect(retargetConflicts([okDev], target)).toEqual([])
    const badDev: DeviceEntry = {
      devid: 'd2', model: 'vx_dtz341', params: {}, overrides: { ghost: {} }, desc: null,
    }
    const conflicts = retargetConflicts([badDev], target)
    expect(conflicts.map(c => c.devid)).toEqual(['d2', 'd2'])
    expect(conflicts.some(c => c.reason.includes('{base}'))).toBe(true)
    expect(conflicts.some(c => c.reason.includes('ghost'))).toBe(true)
  })
})
