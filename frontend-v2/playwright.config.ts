// frontend-v2/playwright.config.ts
// e2e（AUV2 计划 §3.1）：自动起 Vite（127.0.0.1:5296），复用本机 Chromium（不下载）。
import { defineConfig } from '@playwright/test'

const CHROME = process.env.CHROME_PATH || '/home/ncpe/.local/bin/chromium'
const PORT = 5296

export default defineConfig({
  testDir: './e2e',
  timeout: 30_000,
  retries: 0,
  workers: 2,
  reporter: [['list']],
  use: {
    baseURL: `http://127.0.0.1:${PORT}`,
    launchOptions: { executablePath: CHROME, args: ['--no-sandbox'] },
    trace: 'retain-on-failure',
  },
  webServer: {
    command: `npm run dev -- --port ${PORT} --strictPort`,
    url: `http://127.0.0.1:${PORT}/login`,
    reuseExistingServer: true,
    timeout: 60_000,
  },
})
