// frontend-v2/vite.config.ts
import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'

// RSIOT_PROXY_TARGET 决定 dev/e2e 的 API 上游（AUV2 计划 §3.1）：
// 默认 http://127.0.0.1:8080（gateway）；真实只读冒烟用 http://127.0.0.1:20000。
const proxyTarget = process.env.RSIOT_PROXY_TARGET || 'http://127.0.0.1:8080'

// gateway 只把 `/api/rsiot/*` 反代到 rs-iot；`/api/v1/*` 会落到 SPA fallback 返回
// index.html。所以**正式构建**（`npm run build`，mode=production，供 gateway rust-embed
// 嵌入）的 API 基址必须带 gateway 前缀。dev / Vitest / Playwright 走缺省 `/api/v1`
// （经 Vite 代理到 RSIOT_PROXY_TARGET 或 mock）。
//
// 2026-12-28 阶段 B 切换首次部署即栽在此：默认基址的包经 gateway 页面能打开，但所有
// API 请求拿到 HTML。这里把它做成构建配置的**默认值**（committed，不依赖可能被忽略的
// .env 文件）；显式设 `VITE_API_BASE` 仍可覆盖。
// 守卫：src/api/prodEnv.test.ts（本文件须保留此默认）+ gateway crate 的
// embedded_index_is_the_frontend_v2_build（入口 bundle 须含此前缀）。
const GATEWAY_API_BASE = '/api/rsiot/api/v1'

export default defineConfig(({ mode }) => ({
  // 静态资源基址：rs-iot 自己的 gateway 嵌入构建用默认 `/`；
  // iot-fleet 控制台（单域名 `/console/` 前缀）用 VITE_BASE=/console/ 构建。
  base: process.env.VITE_BASE || '/',
  plugins: [vue()],
  // 构建期把 VITE_API_BASE 烘焙进产物：优先环境变量，其次 production 的 gateway 基址，
  // 其余（development / test）留空 → runtime 回落 `/api/v1`。
  define: {
    'import.meta.env.VITE_API_BASE': JSON.stringify(
      process.env.VITE_API_BASE ?? (mode === 'production' ? GATEWAY_API_BASE : ''),
    ),
  },
  server: {
    port: 5280,
    proxy: {
      '/api': { target: proxyTarget, changeOrigin: true },
    },
  },
  // outDir 可用 VITE_OUT_DIR 覆盖，避免覆盖分布在别处的默认产物（如 dist-console）。
  build: { outDir: process.env.VITE_OUT_DIR || 'dist' },
}))
