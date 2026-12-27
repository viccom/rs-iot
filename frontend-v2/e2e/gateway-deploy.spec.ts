// frontend-v2/e2e/gateway-deploy.spec.ts
// 网关部署验收（AUV2-CLOSE-2，2026-12-28）：对**真实 gateway**（rust-embed 嵌入的正式构建包）
// 跑登录 + 12 条业务路由 + 旧路由重定向 + 深色切换 + SSE，并断言没有任何 API 请求拿到
// HTML（落到 SPA fallback = API 基址错的症状）。
//
// 为什么单独一份、且缺省跳过：其余 e2e 跑在 Vite dev（基址 /api/v1、API 全 mock），永远
// 走不到「经 gateway 部署」这条路径——阶段 B 切换首次部署就栽在这里：默认基址的包页面
// 能打开，但所有 API 拿到 HTML；修完基址后登录又被 gateway 的 JWT 中间件拦（没走
// 免鉴权入口 /api/gw/login）。两处缺陷 dev e2e 都是绿的。
//
// 用法（需要本机 gateway + rs-iot 在跑、开发默认账号可登录）：
//   先构建正式包：cd frontend-v2 && npm run build
//   再重建 gateway 并起在任意端口（建议旁路端口，验收通过再切生产）：
//     cargo build --release -p rsiot-gateway --locked -j 2
//     ./target/release/rsiot-gateway <改了 listen 的 gateway.toml> &
//   GW_BASE=http://127.0.0.1:18089 npx playwright test e2e/gateway-deploy.spec.ts
// 可选：GW_USER / GW_PASS（缺省 admin/admin）。只读导航，不改任何数据。
import { expect, test } from '@playwright/test'

const base = process.env.GW_BASE
const user = process.env.GW_USER || 'admin'
const pass = process.env.GW_PASS || 'admin'

const ROUTES = ['overview', 'instances', 'data', 'alarms', 'control', 'models', 'scripts', 'market', 'syslogs', 'integrations', 'config', 'design']
/** v1 旧路由 → v2 路由（router.ts 的 5 条重定向；书签用户不断链）。 */
const OLD_ROUTES: Record<string, string> = {
  dashboard: '/overview',
  telemetry: '/data',
  collectors: '/instances',
  lua: '/scripts',
  diagnostics: '/syslogs',
}

test.describe('网关部署验收（真实 gateway，rust-embed 正式包）', () => {
  test.skip(!base, '未设 GW_BASE——跳过（需本机 gateway + rs-iot 在跑，见文件头）')
  test.describe.configure({ mode: 'serial' })

  test('登录可用、12 条业务路由取到数据、无 API 拿到 HTML、旧路由重定向、SSE 建立、深色可切', async ({ page }) => {
    test.setTimeout(180_000)
    const pageErrors: string[] = []
    const badApi: string[] = []
    let sseOk = false
    const okApi = new Set<string>()

    page.on('pageerror', (e) => pageErrors.push(`${new URL(page.url()).pathname} :: ${e.message}`))
    page.on('response', (r) => {
      const url = r.url()
      if (!url.includes('/api/')) return
      const path = new URL(url).pathname
      const type = r.headers()['content-type'] ?? ''
      if (path.endsWith('/events')) {
        if (r.status() === 200 && type.includes('text/event-stream')) sseOk = true
        return
      }
      if (r.status() >= 400) badApi.push(`${r.status()} ${path}`)
      else if (type.includes('text/html')) badApi.push(`HTML ${path}`)
      else okApi.add(path)
    })

    // 1) 未登录访问根 → 守卫送到登录页；页面确为管理台 v2
    await page.goto(`${base}/`)
    await expect(page).toHaveURL(/\/login/, { timeout: 15_000 })
    await expect(page).toHaveTitle(/rs-iot 管理台/)

    // 2) 登录：走 gateway 免鉴权入口并拿到会话（离开登录页 = 有 token）
    const loginResp = page.waitForResponse((r) => r.url().includes('/api/gw/login') && r.request().method() === 'POST')
    await page.fill('input[name="user_id"]', user)
    await page.fill('input[name="pass"]', pass)
    await page.click('button[type="submit"]')
    expect((await loginResp).status(), 'POST /api/gw/login 应 200（401 = 凭据错；其它 = gateway 未转发）').toBe(200)
    await expect(page).not.toHaveURL(/\/login/, { timeout: 15_000 })

    // 3) 12 条业务路由：每页至少一个 API 取到非 HTML 的 2xx，且无 pageerror
    const perRoute: Record<string, number> = {}
    for (const route of ROUTES) {
      okApi.clear()
      const before = pageErrors.length
      await page.goto(`${base}/${route}`)
      await page.waitForLoadState('networkidle', { timeout: 20_000 }).catch(() => {})
      await page.waitForTimeout(300)
      perRoute[route] = okApi.size
      expect(pageErrors.length, `/${route} 出现 pageerror：${pageErrors.slice(before).join(' | ')}`).toBe(before)
    }
    expect(perRoute, '各业务路由取到数据的 API 数（0 = 页面空转）').toEqual(expect.objectContaining(Object.fromEntries(ROUTES.map((r) => [r, expect.any(Number)]))))
    for (const route of ROUTES) expect(perRoute[route], `/${route} 没有任何 API 取到数据`).toBeGreaterThan(0)

    // 4) 旧路由重定向（已登录）
    for (const [old, want] of Object.entries(OLD_ROUTES)) {
      await page.goto(`${base}/${old}`)
      await expect(page).toHaveURL(new RegExp(`${want.replaceAll('/', '\\/')}$`), { timeout: 10_000 })
    }

    // 5) 深色切换：v2 以 `<html data-theme="dark">` 表达（lib/theme.ts），刷新后保持。
    //    不依赖初始主题（文案随态变），断言切换后与刷新后都=对侧值。
    await page.goto(`${base}/overview`)
    await page.waitForLoadState('networkidle', { timeout: 20_000 }).catch(() => {})
    const themeBtn = page.locator('button[title^="切换"]')
    await expect(themeBtn).toHaveCount(1)
    const before = (await page.locator('html').getAttribute('data-theme')) ?? ''
    const toggled = before === 'dark' ? 'light' : 'dark'
    await themeBtn.click()
    await expect(page.locator('html')).toHaveAttribute('data-theme', toggled)
    await page.reload()
    await expect(page.locator('html'), '主题键应持久化：刷新后主题不变').toHaveAttribute('data-theme', toggled)

    // 6) 汇总断言
    expect(badApi, '异常 API 响应（>=400 或期望 JSON 却拿到 HTML）').toEqual([])
    expect(pageErrors).toEqual([])
    expect(sseOk, 'SSE /events 应以 text/event-stream 建立（靠登录下发的同源 cookie）').toBe(true)
  })
})
