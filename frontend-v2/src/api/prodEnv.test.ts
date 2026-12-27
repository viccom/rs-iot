// frontend-v2/src/api/prodEnv.test.ts
// 生产构建 API 基址守卫：gateway 只反代 `/api/rsiot/*`，正式构建（gateway rust-embed
// 嵌入包）若用默认 `/api/v1` 基址，页面能打开但所有 API 拿到 SPA fallback 的 HTML
// （2026-12-28 阶段 B 切换首次部署实测）。
//
// 默认值在 `vite.config.ts` 里（build 配置的 `define`，committed）——不是 .env 文件，
// 避免“文件被 gitignore 挡在提交外、CI 缺文件”这类脆弱（首次就是栽在全局 .env.* 忽略上）。
// 本测试把 vite.config 的该默认钉死，防止被改回或删掉；真正的端到端守卫在 gateway crate
// 的 embedded_index_is_the_frontend_v2_build（查入口 bundle 是否含此前缀）。
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { describe, expect, it } from 'vitest'

const GATEWAY_API_BASE = '/api/rsiot/api/v1'
const configSrc = readFileSync(resolve(__dirname, '..', '..', 'vite.config.ts'), 'utf8')

describe('正式构建 API 基址（gateway rust-embed 嵌入包）', () => {
  it('vite.config.ts 把 production 模式的 VITE_API_BASE 默认设为 gateway 反代前缀', () => {
    expect(configSrc).toContain(`const GATEWAY_API_BASE = '${GATEWAY_API_BASE}'`)
    // production 分支使用该常量
    expect(configSrc).toMatch(/mode\s*===\s*'production'\s*\?\s*GATEWAY_API_BASE/)
    // 构建期烘焙（define），而非只写注释
    expect(configSrc).toContain("'import.meta.env.VITE_API_BASE'")
  })

  it('基址与 gateway 反代挂载点一致：/api/rsiot + rs-iot 的 /api/v1', () => {
    expect(GATEWAY_API_BASE.startsWith('/api/rsiot/')).toBe(true)
    expect(GATEWAY_API_BASE.endsWith('/api/v1')).toBe(true)
    expect(GATEWAY_API_BASE).not.toMatch(/\/$/) // 无尾斜杠：apiBase() 直接拼 `${path}`
    expect(configSrc).toContain(GATEWAY_API_BASE)
  })

  it('dev / test 模式基址留空（回落 /api/v1，经 Vite 代理）——不被生产覆盖污染', () => {
    // define 的三元：非 production 分支求值为 ''（apiBase() 因空串回落缺省）
    expect(configSrc).toMatch(/:\s*''\)/)
    // Vitest 跑在 mode=test：不注入 import.meta.env.VITE_API_BASE → apiBase() 回落缺省。
    expect(import.meta.env.VITE_API_BASE ?? '/api/v1').not.toBe(GATEWAY_API_BASE)
  })
})
