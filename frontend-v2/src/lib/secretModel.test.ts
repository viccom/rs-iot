// frontend-v2/src/lib/secretModel.test.ts
import { describe, expect, it } from 'vitest'
import { sortSecrets, validateSecretForm } from './secretModel'

describe('AUV2-B 密钥库纯逻辑', () => {
  it('ref 规则 secret: + 小写 [a-z0-9_-]+；值必填', () => {
    expect(validateSecretForm('secret:onenet_key', 'v')).toBe('')
    expect(validateSecretForm('onenet_key', 'v')).toContain('secret: 前缀')
    expect(validateSecretForm('secret:Bad-Key', 'v')).toContain('secret: 前缀')
    expect(validateSecretForm('secret:ok', '')).toContain('请输入明文值')
  })
  it('sortSecrets 按 ref 字典序', () => {
    expect(sortSecrets([{ ref: 'secret:b' }, { ref: 'secret:a' }]).map((x) => x.ref)).toEqual(['secret:a', 'secret:b'])
  })
})
