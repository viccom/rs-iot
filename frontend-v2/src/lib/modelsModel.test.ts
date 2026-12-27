// frontend-v2/src/lib/modelsModel.test.ts
import { describe, expect, it } from 'vitest'
import { buildBatchDevices, buildDevregRows, buildModelRows, clonePayload, deriveSyncInfo, parseAdoptJson, parseParamsText, upgradeCandidates } from './modelsModel'
import type { DeviceModel } from './devmeta'

const M = (over: Partial<DeviceModel>): DeviceModel => ({
  model_id: 'm@1',
  vendor: 'viccom',
  model_no: 'X1',
  category: 'water-meter',
  desc: null,
  params: [],
  tags: [],
  ...over,
})

describe('buildModelRows', () => {
  it('平台托管/本地来源、点数、引用设备计数、修订号', () => {
    const models = {
      'wm-basic@2': M({ model_id: 'wm-basic@2', tags: [{ name: 'flow', data_type: 'f32', desc: null, unit: null, addr: null, rw: 'r', props: { history: true, deadband: null, desc: null, unit: null } }], provenance: { source: 'dmp', source_id: 'x', source_version: '1', source_revision: 2, projection: 'rs-iot-edge@3', synced_at: 1, content_hash: 'h' } }),
      'local_m': M({ model_id: 'local_m' }),
    }
    const devreg = {
      d1: { devid: 'd1', model: 'wm-basic@2', params: {}, overrides: {}, desc: null },
      d2: { devid: 'd2', model: 'wm-basic@2', params: {}, overrides: {}, desc: null },
    }
    const rows = buildModelRows(models, devreg)
    const managed = rows.find((r) => r.model_id === 'wm-basic@2')!
    expect(managed.managed).toBe(true)
    expect(managed.source).toBe('平台托管')
    expect(managed.points).toBe(1)
    expect(managed.refs).toBe(2)
    expect(managed.revision).toBe(2)
    expect(rows.find((r) => r.model_id === 'local_m')!.source).toBe('本地')
  })
})

describe('clonePayload：复刻去 provenance', () => {
  it('默认 <id>-local；显式新 ID；provenance 清空', () => {
    const m = M({ provenance: { source: 'dmp', source_id: 'x', source_version: '1', source_revision: 1, projection: 'p', synced_at: 1, content_hash: 'h' } })
    const c = clonePayload(m)
    expect(c.model_id).toBe('m@1-local')
    expect(c.provenance).toBeNull()
    expect(clonePayload(m, 'mine').model_id).toBe('mine')
  })
})

describe('buildDevregRows / upgradeCandidates', () => {
  it('设备行参数 JSON 化；同 code 多 revision 计为可升级族', () => {
    const devreg = { d1: { devid: 'd1', model: 'wm@1', params: { hbase: '0' }, overrides: {}, desc: null } }
    expect(buildDevregRows(devreg)[0].params).toBe('{"hbase":"0"}')
    const models = { 'wm@1': M({ model_id: 'wm@1' }), 'wm@2': M({ model_id: 'wm@2' }) }
    expect(upgradeCandidates(devreg, models)).toBe(1)
  })
})

describe('FIX2 deriveSyncInfo：GET /sync/status 的真实形状 {models:[ManagedModelStatus]}', () => {
  it('connected=请求成功；projection 取条目；lastSync 取最大 synced_at；managed=条目数', () => {
    const info = deriveSyncInfo(true, [
      { model_id: 'wm@2', source_revision: 2, projection: 'rs-iot-edge@3', synced_at: 1700000000 },
      { model_id: 'pm@1', source_revision: 1, projection: 'rs-iot-edge@3', synced_at: 1700000500 },
    ])
    expect(info).toEqual({ connected: true, projection: 'rs-iot-edge@3', lastSync: 1700000500, managed: 2 })
    expect(deriveSyncInfo(false, [])).toEqual({ connected: false, projection: '', lastSync: null, managed: 0 })
    expect(deriveSyncInfo(true, [])).toEqual({ connected: true, projection: '', lastSync: null, managed: 0 })
  })

  it('buildModelRows 用 sync 条目的 source_revision 覆盖 rev（托管模型版本/修订）', () => {
    const models = { 'wm@2': M({ model_id: 'wm@2', provenance: { source: 'dmp' } as unknown as DeviceModel['provenance'] }) }
    const rows = buildModelRows(models, {}, [{ model_id: 'wm@2', source_revision: 7, projection: 'p' }])
    expect(rows[0].revision).toBe(7)
    expect(rows[0].managed).toBe(true)
  })
})

describe('AUV2-E parseAdoptJson（sync/adopt 前置校验）', () => {
  it('合法平台模型 JSON（含 provenance）→ payload + modelId', () => {
    const r = parseAdoptJson(JSON.stringify({
      model_id: 'demo_water@7',
      provenance: { source_id: 'demo_water', source_revision: 7, content_hash: 'h' },
    }))
    expect(r.ok).toBe(true)
    if (r.ok) { expect(r.modelId).toBe('demo_water@7'); expect(r.payload.model_id).toBe('demo_water@7') }
  })
  it('缺 model_id 时用 source_id@revision 推导；缺 provenance/source_id/坏 JSON 报具体错误', () => {
    const derived = parseAdoptJson(JSON.stringify({ provenance: { source_id: 'm', source_revision: 3 } }))
    expect(derived.ok && derived.modelId).toBe('m@3')
    expect(parseAdoptJson('{bad').ok).toBe(false)
    expect(parseAdoptJson('[]')).toEqual({ ok: false, error: '平台模型 JSON 须为对象' })
    const noProv = parseAdoptJson(JSON.stringify({ model_id: 'x' }))
    expect(noProv.ok === false && noProv.error).toContain('缺 provenance')
    const noSrc = parseAdoptJson(JSON.stringify({ model_id: 'x', provenance: {} }))
    expect(noSrc.ok === false && noSrc.error).toContain('provenance.source_id')
  })
})

describe('AUV2-F buildBatchDevices（devreg/batch 前置校验）', () => {
  it('devid 合法、批内重复、模型存在；params 文本解析', () => {
    const ok = buildBatchDevices([{ devid: 'dev_wm9', model: 'demo_water', params: 'hbase=900, io=0' }], ['demo_water'])
    expect(ok.ok).toBe(true)
    if (ok.ok) {
      expect(ok.devices).toEqual([{ devid: 'dev_wm9', model: 'demo_water', params: { hbase: '900', io: '0' }, overrides: {}, desc: null }])
    }
    expect(buildBatchDevices([], ['m']).ok).toBe(false)
    const dup = buildBatchDevices([{ devid: 'd1', model: 'm', params: '' }, { devid: 'd1', model: 'm', params: '' }], ['m'])
    expect(dup.ok === false && dup.index).toBe(1)
    const badModel = buildBatchDevices([{ devid: 'd1', model: 'nope', params: '' }], ['m'])
    expect(badModel.ok === false && badModel.error).toContain('模型不存在')
    const badId = buildBatchDevices([{ devid: 'a b', model: 'm', params: '' }], ['m'])
    expect(badId.ok === false && badId.error).toContain('devid 非法')
    // RV-18：devid 与后端一致：不允许 '.'，允许首字符字母/数字与后续 _/-
    expect(buildBatchDevices([{ devid: 'dev.wm1', model: 'm', params: '' }], ['m']).ok).toBe(false)
    expect(buildBatchDevices([{ devid: 'dev_wm-1', model: 'm', params: '' }], ['m']).ok).toBe(true)
    expect(parseParamsText('a=1 b=2，c=3')).toEqual({ a: '1', b: '2', c: '3' })
  })
})
