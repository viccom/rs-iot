// frontend-v2/e2e/shell.spec.ts
// T4：壳层（导航 3 组/图标在左/激活态/面包屑/顶栏/主题持久化/≤880px 横向导航）。
import { expect, test, type Page } from '@playwright/test'

const BUSINESS = [
  { path: '/overview', group: '监控', title: '总览' },
  { path: '/instances', group: '监控', title: '实例' },
  { path: '/data', group: '监控', title: '数据' },
  { path: '/alarms', group: '监控', title: '告警' },
  { path: '/control', group: '监控', title: '控制' },
  { path: '/models', group: '模型与脚本', title: '设备模型' },
  { path: '/scripts', group: '模型与脚本', title: '脚本和包' },
  { path: '/market', group: '模型与脚本', title: '云端市场' },
  { path: '/syslogs', group: '系统', title: '系统日志' },
  { path: '/integrations', group: '系统', title: '外部集成' },
  { path: '/config', group: '系统', title: '系统配置' },
  { path: '/design', group: '', title: '设计规范' },
]

async function withSession(page: Page) {
  await page.addInitScript(() => {
    localStorage.setItem('webhmi_token', 'e2e-token')
    localStorage.setItem('webhmi_user', 'admin')
  })
}

test('@T4 12 条业务路由可达：激活态、面包屑、无右侧补充字符', async ({ page }) => {
  await withSession(page)
  for (const r of BUSINESS) {
    await page.goto(r.path)
    await expect(page.locator('h1')).toHaveText(r.title)
    const active = page.locator('.nav-item.is-active')
    await expect(active).toHaveCount(1)
    await expect(active).toHaveText(r.title)
    await expect(active).toHaveAttribute('aria-current', 'page')
    // 菜单名 = 图标 + 纯文字（不允许右侧补充字符）
    await expect(active).toHaveText(new RegExp(`^${r.title}$`))
    const crumb = page.locator('.crumb')
    if (r.group) await expect(crumb).toHaveText(`${r.group} / ${r.title}`)
    else await expect(crumb).toHaveText(r.title)
  }
})

test('@T4 导航为 3 组 + 设计规范页脚，图标均在文字左侧', async ({ page }) => {
  await withSession(page)
  await page.goto('/overview')
  await expect(page.locator('.nav-group-title')).toHaveText(['监控', '模型与脚本', '系统'])
  await expect(page.locator('.nav-foot .nav-item')).toHaveText('设计规范')
  for (const item of await page.locator('.nav-item').all()) {
    const svg = item.locator('svg.ico')
    await expect(svg).toHaveCount(1)
    const svgBox = await svg.boundingBox()
    const textBox = await item.locator('span.nav-label').boundingBox()
    expect(svgBox!.x).toBeLessThan(textBox!.x)
  }
})

test('@T4 主题切换写入 data-theme 并跨刷新持久化（默认浅色）', async ({ page }) => {
  await withSession(page)
  await page.goto('/overview')
  const app = page.locator('.app')
  await expect(app).toHaveAttribute('data-theme', 'light')
  await page.getByRole('button', { name: '切换主题' }).click()
  await expect(app).toHaveAttribute('data-theme', 'dark')
  await page.reload()
  await expect(app).toHaveAttribute('data-theme', 'dark')
  expect(await page.evaluate(() => localStorage.getItem('rsiot_admin_v2_theme'))).toBe('dark')
})

test('@T4 ≤880px 侧栏转横向导航、无页面横向溢出', async ({ page }) => {
  await withSession(page)
  await page.setViewportSize({ width: 390, height: 844 })
  await page.goto('/overview')
  const dir = await page.locator('.sidebar').evaluate((el) => getComputedStyle(el).flexDirection)
  expect(dir).toBe('row')
  const overflow = await page.evaluate(
    () => document.documentElement.scrollWidth <= document.documentElement.clientWidth,
  )
  expect(overflow).toBe(true)
})

test('@T4 旧路由重定向到 v2 路径', async ({ page }) => {
  await withSession(page)
  const cases: [string, string][] = [
    ['/dashboard', '/overview'],
    ['/telemetry', '/data'],
    ['/collectors', '/instances'],
    ['/lua', '/scripts'],
    ['/diagnostics', '/syslogs'],
  ]
  for (const [from, to] of cases) {
    await page.goto(from)
    await expect(page).toHaveURL(new RegExp(`${to}$`))
  }
})

test('@FIX1/A5 顶栏网关 ID 取 /config 的 api.hwid（取不到显示「—」）', async ({ page }) => {
  await withSession(page)
  await page.route('**/api/v1/config', (r) =>
    r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ api: { hwid: 'eiot1653181e' } }) }),
  )
  await page.goto('/overview')
  await expect(page.locator('.gw-id')).toHaveText('eiot1653181e')
  await expect(page.locator('.gw-id')).toHaveAttribute('title', '网关 ID')
})
