// frontend-v2/src/lib/marketModel.test.ts
import { describe, expect, it } from 'vitest'
import { scriptStatus, modelStatus, countBy, scriptSubtypes, modelSubtypes } from './marketModel'

const SCRIPT = [
  { id: 'viccom/meter', publisher: 'viccom', kind: 'script', version: '1.2.0', channel: 'stable', roles: ['collector'], size: 1024, installed: true, installed_version: '1.1.0', allowed: true },
  { id: 'viccom/power', publisher: 'viccom', kind: 'script', version: '2.0.0', channel: 'stable', roles: ['transform'], size: 2048, installed: false, installed_version: null, allowed: true },
  { id: 'bad/x', publisher: 'bad', kind: 'script', version: '0.1.0', channel: 'beta', roles: ['collector'], size: 512, installed: false, installed_version: null, allowed: false },
]

const MODEL = [
  { model_code: 'wm-basic', model_id: 'wm-basic@2', revision: 2, vendor_id: 'viccom', vendor: 'viccom', category_id: 'water', category: 'water-meter', points: 12, synced: true },
  { model_code: 'em-basic', model_id: 'em-basic@1', revision: 1, vendor_id: 'viccom', vendor: 'viccom', category_id: 'power', category: 'electric-meter', points: 20, synced: false },
]

describe('scriptStatus / modelStatus', () => {
  it('脚本：未装/已装/可升级/未授权；模型：synced→已安装', () => {
    expect(scriptStatus(SCRIPT[0])).toBe('可升级')
    expect(scriptStatus(SCRIPT[1])).toBe('未安装')
    expect(scriptStatus({ ...SCRIPT[0], installed_version: '1.2.0' })).toBe('已安装')
    expect(scriptStatus(SCRIPT[2])).toBe('未授权')
    expect(modelStatus(MODEL[0])).toBe('已安装')
    expect(modelStatus(MODEL[1])).toBe('未安装')
  })
})

describe('子类型与状态计数（各市场独立）', () => {
  it('脚本按 roles，模型按 category；切市场不混算', () => {
    expect(scriptSubtypes(SCRIPT)).toEqual([
      { value: 'all', label: '全部', count: 3 },
      { value: 'collector', label: 'collector', count: 2 },
      { value: 'transform', label: 'transform', count: 1 },
    ])
    expect(modelSubtypes(MODEL).map((x) => x.value)).toEqual(['all', 'electric-meter', 'water-meter'])
    expect(countBy(SCRIPT.map(scriptStatus))).toMatchObject({ 全部: 3, 可升级: 1, 未安装: 1, 未授权: 1 })
  })
})
