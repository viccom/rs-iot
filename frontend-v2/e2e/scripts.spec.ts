// frontend-v2/e2e/scripts.spec.ts
import { expect, test, type Page } from '@playwright/test'

const scripts = [
  { name: 'cx_power', role: 'transform', version_count: 2, latest_ts: 1700000100, referenced_by: ['cx_power'], managed: false },
  { name: 'hub_meter', role: 'collector', version_count: 3, latest_ts: 1700000200, referenced_by: [], managed: true },
]
const packages = [
  { install_name: 'hub_meter', id: 'viccom/meter', version: '1.2.0', channel: 'stable', kind: 'script', roles: ['collector'], source: 'hub', trust: 'signed', modified: false, referenced_by: [] },
]

async function mockAll(page: Page) {
  const routes: [string, unknown][] = [
    ['**/api/v1/lua/scripts*', { scripts }],
    ['**/api/v1/lua/script?name=*', { name: 'cx_power', content: '-- @role transform\nfunction on_rtdata(ctx, batch)\nend\n' }],
    ['**/api/v1/lua/script/versions*', { versions: [{ ts: 1700000100, size: 120 }, { ts: 1699990000, size: 110 }] }],
    ['**/api/v1/lua/script/validate', { ok: false, role: 'transform', errors: [{ line: 4, message: "unexpected symbol near ','" }], warnings: [] }],
    ['**/api/v1/lua/script/save', { status: 'ok' }],
    ['**/api/v1/lua/packages', { packages }],
    ['**/api/v1/lua/packages/*/detach', { status: 'ok', kind: 'local' }],
    ['**/api/v1/lua/packages/*/clone', { status: 'ok', kind: 'local' }],
    ['**/api/v1/lua/packages/*', { manifest: { id: 'viccom/meter' }, files: [] }],
    ['**/api/v1/inst/roster', []],
    ['**/api/v1/logs/recent*', []],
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

test('@T10 本地脚本表 + 托管脚本只读', async ({ page }) => {
  await page.goto('/scripts')
  const hubRow = page.locator('tbody tr', { hasText: 'hub_meter' })
  await expect(hubRow).toContainText('Hub 托管')
  await hubRow.getByRole('button', { name: '查看' }).click()
  const drawer = page.getByRole('dialog', { name: /脚本 · hub_meter/ })
  await expect(drawer.locator('.note.warn')).toContainText('只读')
  await expect(drawer.getByRole('button', { name: '保存' })).toBeDisabled()
})

test('@T10 新建脚本：模板 @role、校验行号、保存走 save', async ({ page }) => {
  let saved: { name?: string; content?: string } = {}
  await page.route('**/api/v1/lua/script/save', async (r) => {
    saved = r.request().postDataJSON()
    await r.fulfill({ status: 200, contentType: 'application/json', body: '{"status":"ok"}' })
  })
  await page.goto('/scripts')
  await page.getByRole('button', { name: '新建脚本' }).click()
  const drawer = page.getByRole('dialog', { name: '新建脚本' })
  await drawer.getByLabel('脚本名').fill('my_transform')
  await drawer.getByLabel('模板').selectOption('transform')
  await expect(drawer.locator('.cm-content')).toContainText('@role transform')
  await drawer.getByRole('button', { name: '校验' }).click()
  await expect(page.locator('.toast.show')).toContainText('第 4 行')
  await drawer.getByRole('button', { name: '保存' }).click()
  await expect.poll(() => saved.name).toBe('my_transform')
  expect(saved.content).toContain('@role transform')
})

test('@T10 已安装托管包：解除托管与复刻', async ({ page }) => {
  let detached = ''
  await page.route('**/api/v1/lua/packages/*/detach', async (r) => {
    detached = r.request().url()
    await r.fulfill({ status: 200, contentType: 'application/json', body: '{"status":"ok"}' })
  })
  let cloned: Record<string, unknown> = {}
  await page.route('**/api/v1/lua/packages/*/clone', async (r) => {
    cloned = r.request().postDataJSON()
    await r.fulfill({ status: 200, contentType: 'application/json', body: '{"status":"ok"}' })
  })
  await page.goto('/scripts')
  await page.getByRole('tab', { name: /已安装托管包/ }).click()
  await expect(page.locator('tbody')).toContainText('hub_meter')
  await page.locator('tbody tr', { hasText: 'hub_meter' }).getByRole('button', { name: '解除托管' }).click()
  await expect.poll(() => detached).toContain('/lua/packages/hub_meter/detach')
  await page.locator('tbody tr', { hasText: 'hub_meter' }).getByRole('button', { name: '复刻' }).click()
  await page.getByLabel('新脚本名').fill('hub_meter_local')
  await page.getByRole('button', { name: '复刻', exact: true }).last().click()
  await expect.poll(() => cloned.new_name).toBe('hub_meter_local')
})
