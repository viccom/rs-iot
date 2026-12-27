// frontend-v2/src/api/prodEnv.test.ts
// 生产构建 API 基址守卫：gateway 只反代 `/api/rsiot/*`，嵌入包若用默认 `/api/v1` 基址，
// 页面能打开但所有 API 拿到 SPA fallback 的 HTML（2026-12-28 阶段 B 切换首次部署实测）。
// `.env.production` 是唯一把基址改对的地方——本测试把它钉死，防止被删/被改回。
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { describe, expect, it } from 'vitest'

const GATEWAY_API_BASE = '/api/rsiot/api/v1'

function readEnvFile(name: string): Record<string, string> {
  const text = readFileSync(resolve(__dirname, '..', '..', name), 'utf8')
  const out: Record<string, string> = {}
  for (const raw of text.split(/\r?\n/)) {
    const line = raw.trim()
    if (!line || line.startsWith('#')) continue
    const eq = line.indexOf('=')
    if (eq > 0) out[line.slice(0, eq).trim()] = line.slice(eq + 1).trim()
  }
  return out
}

describe('生产构建 API 基址（gateway rust-embed 嵌入包）', () => {
  it('.env.production 把 VITE_API_BASE 设为 gateway 反代前缀', () => {
    const env = readEnvFile('.env.production')
    expect(env.VITE_API_BASE).toBe(GATEWAY_API_BASE)
  })

  it('基址与 gateway 的反代挂载点一致：/api/rsiot + rs-iot 的 /api/v1', () => {
    // rs-iot 端点是 `/api/v1/...`；gateway nest_service("/api/rsiot") 原样转发剩余路径。
    const env = readEnvFile('.env.production')
    expect(env.VITE_API_BASE?.startsWith('/api/rsiot/')).toBe(true)
    expect(env.VITE_API_BASE?.endsWith('/api/v1')).toBe(true)
    expect(env.VITE_API_BASE).not.toMatch(/\/$/) // 无尾斜杠：apiBase() 直接拼 `${path}`
  })

  it('dev / test 模式的基址缺省仍为 /api/v1（不被生产覆盖污染）', () => {
    // Vitest 跑在 mode=test：不加载 .env.production，apiBase() 回落缺省值。
    expect(import.meta.env.VITE_API_BASE ?? '/api/v1').not.toBe(GATEWAY_API_BASE)
  })
})
