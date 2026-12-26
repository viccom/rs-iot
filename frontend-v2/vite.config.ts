// frontend-v2/vite.config.ts
import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'

// RSIOT_PROXY_TARGET 决定 dev/e2e 的 API 上游（AUV2 计划 §3.1）：
// 默认 http://127.0.0.1:8080（gateway）；真实只读冒烟用 http://127.0.0.1:20000。
const proxyTarget = process.env.RSIOT_PROXY_TARGET || 'http://127.0.0.1:8080'

export default defineConfig({
  plugins: [vue()],
  server: {
    port: 5280,
    proxy: {
      '/api': { target: proxyTarget, changeOrigin: true },
    },
  },
  build: { outDir: 'dist' },
})
