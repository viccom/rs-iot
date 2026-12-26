// frontend-v2/src/lib/configModel.test.ts
import { describe, expect, it } from 'vitest'
import { contrastRatio, gatewayIdOf, groupConfig, maskSecrets, relativeLuminance, weakJwt } from './configModel'

describe('maskSecrets：敏感键脱敏', () => {
  it('token/password/secret/jwt_secret 一律 ***，嵌套保持结构', () => {
    const masked = maskSecrets({
      api: { api_port: 20000, jwt_secret: 'dev-secret' },
      lua: { catalog_token: 'abc', catalog_url: 'https://hub' },
      devmodel_catalog_token: 'x',
      mqtt: { password: 'p', host: '' },
    })
    expect(masked.api.jwt_secret).toBe('***')
    expect(masked.lua.catalog_token).toBe('***')
    expect(masked.devmodel_catalog_token).toBe('***')
    expect(masked.mqtt.password).toBe('***')
    expect(masked.lua.catalog_url).toBe('https://hub')
    expect(masked.api.api_port).toBe(20000)
  })
})

describe('groupConfig：五组只读视图', () => {
  it('服务/存储/脚本与包/设备模型平台/北向与日志', () => {
    const cfg = {
      api_port: 20000,
      api_bind_host: '0.0.0.0',
      hwid: 'eiot1',
      jwt_secret: 'dev-secret',
      lux: { resp: '127.0.0.1:20001', data_dir: './data/lux' },
      history: { enabled: true, retention_days: 30, max_memory_mb: 256 },
      lua: { scripts_dir: 'scripts', catalog_url: 'https://hub/catalog', catalog_token: 'x', publishers: ['viccom'] },
      devmodel_catalog_url: 'https://models', devmodel_catalog_token: 'y', devmodel_projection: 'rs-iot-edge@3',
      mqtt: { host: '' },
      log: { level: 'info', dir: './logs' },
      bridge: { enabled: false },
    }
    const groups = groupConfig(maskSecrets(cfg))
    expect(groups.map((g) => g.title)).toEqual(['服务', '存储', '脚本与包', '设备模型平台', '北向与日志'])
    const service = groups[0].items
    expect(service).toEqual(
      expect.arrayContaining([
        expect.objectContaining({ key: 'API 端口', value: '20000' }),
        expect.objectContaining({ key: '绑定地址', value: '0.0.0.0' }),
        expect.objectContaining({ key: 'JWT 密钥', value: '***', mono: true, warn: true }),
      ]),
    )
    expect(groups[1].items).toEqual(expect.arrayContaining([expect.objectContaining({ key: '历史存储', value: '已启用 · 30 天' })]))
  })
})

describe('weakJwt：开发弱密钥提示', () => {
  it('默认/弱/空密钥给出警示，强密钥不提示', () => {
    expect(weakJwt('dev-secret')).toBe(true)
    expect(weakJwt('')).toBe(true)
    expect(weakJwt('rsiot-dev-jwt-secret')).toBe(true)
    expect(weakJwt('Zx9!kLm2#Qp7$Rt4&Wv8*Nb3@Hs6%Yd1')).toBe(false)
  })
})

describe('contrast：WCAG 对比度实算', () => {
  it('白底主色 #1f4e8c ≈ 8.3；白于白 = 1', () => {
    expect(relativeLuminance('#ffffff')).toBeCloseTo(1, 5)
    const c = contrastRatio('#1f4e8c', '#ffffff')
    expect(c).toBeGreaterThan(8.2)
    expect(c).toBeLessThan(8.4)
    expect(contrastRatio('#ffffff', '#ffffff')).toBe(1)
  })
})

describe('FIX1/A5 gatewayIdOf：顶栏网关 ID 取 /config 的 api.hwid（缺省回退 cfg.hwid，再缺省空串）', () => {
  it('优先 api.hwid；其次顶层 hwid；数字也转字符串；缺失返回空串', () => {
    expect(gatewayIdOf({ api: { hwid: 'eiot1653181e' }, hwid: 'top' })).toBe('eiot1653181e')
    expect(gatewayIdOf({ hwid: 'top-only' })).toBe('top-only')
    expect(gatewayIdOf({ api: { hwid: 12345 } })).toBe('12345')
    expect(gatewayIdOf({ api: {} })).toBe('')
    expect(gatewayIdOf(null)).toBe('')
  })
})
