// frontend-v2/src/lib/secretModel.ts
// 密钥库纯逻辑（AUV2-B）：ref 校验、表单校验、排序。
export const SECRET_REF_RE = /^secret:[a-z0-9_-]+$/

/** 表单校验：返回空串 = 通过。 */
export function validateSecretForm(ref: string, value: string): string {
  if (!SECRET_REF_RE.test(ref.trim())) {
    return 'ref 须为 secret: 前缀 + 小写字母 / 数字 / 下划线 / 连字符（如 secret:onenet_key）'
  }
  if (!value) return '请输入明文值（只写不回显，保存后仅显示掩码）'
  return ''
}

export function sortSecrets<T extends { ref: string }>(list: T[]): T[] {
  return [...list].sort((a, b) => a.ref.localeCompare(b.ref))
}
