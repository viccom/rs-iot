// frontend-v2/e2e/market.spec.ts
import { expect, test, type Page } from '@playwright/test'

const scriptCatalog = {
  channel: 'stable',
  generated_at: 1700000000,
  items: [
    { id: 'viccom/meter', publisher: 'viccom', kind: 'script', version: '1.2.0', channel: 'stable', roles: ['collector'], size: 1024, installed: true, installed_version: '1.1.0', allowed: true },
    { id: 'viccom/power', publisher: 'viccom', kind: 'script', version: '2.0.0', channel: 'stable', roles: ['transform'], size: 2048, installed: false, installed_version: null, allowed: true },
    { id: 'bad/x', publisher: 'bad', kind: 'script', version: '0.1.0', channel: 'beta', roles: ['collector'], size: 512, installed: false, installed_version: null, allowed: false },
  ],
}
const modelCatalog = {
  projection: 'rs-iot-edge@3',
  items: [
    { model_code: 'wm-basic', model_id: 'wm-basic@2', revision: 2, vendor_id: 'viccom', vendor: 'viccom', category_id: 'water', category: 'water-meter', points: 12, synced: false },
  ],
}

async function mockAll(page: Page) {
  const routes: [string, unknown][] = [
    ['**/api/v1/plugins', { sources: [], sinks: [], schema_version: 1, schemas: [], capabilities: {} }],
    ['**/api/v1/lua/packages/catalog*', scriptCatalog],
    ['**/api/v1/devmodel/catalog*', modelCatalog],
    ['**/api/v1/lua/packages/sync', { applied: ['viccom/meter@1.2.0'], warnings: [] }],
    ['**/api/v1/devmodel/pull', { applied: 1, skipped: 0, conflicts: [] }],
    ['**/api/v1/lua/packages', { packages: [] }],
  ]
  for (const [p, body] of routes) {
    await page.route(p, (r) => r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(body) }))
  }
}

test.beforeEach(async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('webhmi_token', 'e2e')
    localStorage.setItem('webhmi_user', 'admin')
  })
  await mockAll(page)
})

test('@T11 脚本市场：状态计数/子类型过滤/安装走 sync/未授权禁用', async ({ page }) => {
  let synced: { packages?: string[] } = {}
  await page.route('**/api/v1/lua/packages/sync', async (r) => {
    synced = r.request().postDataJSON()
    await r.fulfill({ status: 200, contentType: 'application/json', body: '{"applied":["viccom/meter@1.2.0"]}' })
  })
  await page.goto('/market')
  await expect(page.locator('.mkt-card')).toHaveCount(3)
  await expect(page.getByRole('button', { name: /可升级 1/ })).toBeVisible()

  // 子类型 transform 只剩 1
  await page.getByRole('button', { name: /transform/ }).click()
  await expect(page.locator('.mkt-card')).toHaveCount(1)
  await expect(page.locator('.mkt-card')).toContainText('viccom/power')

  // 未授权包安装禁用
  await page.getByRole('button', { name: /^全部/ }).last().click()
  const blocked = page.locator('.mkt-card', { hasText: 'bad/x' })
  await expect(blocked.getByRole('button', { name: '安装' })).toBeDisabled()

  // 安装可升级包
  await page.locator('.mkt-card', { hasText: 'viccom/meter' }).getByRole('button', { name: '升级' }).click()
  await expect.poll(() => synced.packages?.[0]).toBe('viccom/meter@1.2.0')
  await expect(page.locator('.toast.show')).toContainText('已安装')
})

test('@T11 设备模型市场：切 Tab 复位子类型并拉取 pull', async ({ page }) => {
  let pulled: { projection?: string; models?: string[] } = {}
  await page.route('**/api/v1/devmodel/pull', async (r) => {
    pulled = r.request().postDataJSON()
    await r.fulfill({ status: 200, contentType: 'application/json', body: '{"applied":1,"skipped":0,"conflicts":[]}' })
  })
  await page.goto('/market')
  await page.getByRole('button', { name: /collector/ }).click()
  await expect(page.locator('.mkt-card')).toHaveCount(2)
  await page.getByRole('tab', { name: /设备模型市场/ }).click()
  await expect(page.locator('.mkt-card')).toHaveCount(1)
  await expect(page.locator('.mkt-card')).toContainText('wm-basic')
  await page.locator('.mkt-card').getByRole('button', { name: '安装到本网关' }).click()
  await expect.poll(() => pulled.models?.[0]).toBe('wm-basic')
  expect(pulled.projection).toBe('rs-iot-edge@3')
})

test('@T11 Hub 不可达：显示可行动错误', async ({ page }) => {
  await page.route('**/api/v1/lua/packages/catalog*', (r) =>
    r.fulfill({ status: 502, contentType: 'application/json', body: '{"error":{"code":"catalog_unreachable","message":"Hub 目录不可达"}}' }),
  )
  await page.goto('/market')
  await expect(page.locator('.note.warn')).toContainText('Hub 不可达')
  await expect(page.locator('.note.warn')).toContainText('Hub 目录不可达')
})

test('@FIX2 市场门禁：能力位 lua_package_market=false → 不可用原因 + 刷新禁用', async ({ page }) => {
  await page.route('**/api/v1/plugins', (r) =>
    r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ sources: [], sinks: [], schema_version: 1, schemas: [], capabilities: { lua_package_market: false, devmodel_market: true } }) }),
  )
  await page.goto('/market')
  await expect(page.locator('.note.warn')).toContainText('lua_package_market=false')
  await expect(page.locator('.source-bar .badge')).toContainText('不可用')
  await expect(page.getByRole('button', { name: '刷新' })).toBeDisabled()
  // 设备模型市场能力位仍为 true（脚本市场不影响模型市场）
  await page.getByRole('tab', { name: /设备模型市场/ }).click()
  await expect(page.locator('.note.warn')).toHaveCount(0)
  await expect(page.getByRole('button', { name: '刷新' })).toBeEnabled()
})
