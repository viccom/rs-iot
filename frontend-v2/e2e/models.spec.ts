// frontend-v2/e2e/models.spec.ts
import { expect, test, type Page } from '@playwright/test'

const models = {
  'wm-basic@2': {
    model_id: 'wm-basic@2', name: '水表基础', vendor: 'viccom', model_no: 'WM-1', category: 'water-meter', protocol: 'modbus', desc: null, params: ['hbase'],
    tags: [{ name: 'flow', data_type: 'f32', desc: null, unit: 'm³/h', addr: 'holding:{hbase}:f32:ABCD', rw: 'r', props: { history: true, deadband: null, desc: null, unit: null } }],
    provenance: { source: 'dmp', source_id: 'wm', source_version: '1', source_revision: 2, projection: 'rs-iot-edge@3', synced_at: 1, content_hash: 'h' },
  },
  'local_meter@1': {
    model_id: 'local_meter@1', name: '本地表', vendor: null, model_no: null, category: 'water-meter', desc: null, params: [], tags: [], provenance: null,
  },
}
const devreg = {
  dev_wm1: { devid: 'dev_wm1', model: 'wm-basic@2', params: { hbase: '0' }, overrides: {}, desc: null },
}

async function mockAll(page: Page) {
  const routes: [string, unknown][] = [
    ['**/api/v1/devmodels', models],
    ['**/api/v1/devreg', devreg],
    // FIX2/C1：/sync/status 真实形状 {models:[ManagedModelStatus]}（无顶层 connected/projection）
    ['**/api/v1/sync/status', { models: [{ model_id: 'wm-basic@2', source: 'dmp', source_id: 'wm-basic', source_version: '2.0.0', source_revision: 2, projection: 'rs-iot-edge@3', synced_at: 1700000000, content_hash: 'h' }] }],
    ['**/api/v1/devmodel/set', { status: 'ok' }],
    ['**/api/v1/devmodel/update', { status: 'ok' }],
    ['**/api/v1/devmodel/clone', { status: 'ok', model_id: 'wm-basic@2-local' }],
    ['**/api/v1/devmodel/delete', { status: 'ok' }],
    ['**/api/v1/sync/detach', { status: 'ok' }],
    ['**/api/v1/devreg/retarget', { status: 'ok', restart_required: true, retargeted: 1 }],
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

test('@T9 模型表：平台托管只读、复刻/解除托管动作', async ({ page }) => {
  let cloned = ''
  await page.route('**/api/v1/devmodel/clone', async (r) => {
    cloned = r.request().postDataJSON().model_id
    await r.fulfill({ status: 200, contentType: 'application/json', body: '{"status":"ok"}' })
  })
  await page.goto('/models')
  // 同步状态条由 {models} 派生：已连接 / projection / 最近同步（不是恒「未连接 / —」）
  const bar = page.locator('.source-bar')
  await expect(bar).toContainText('已连接')
  await expect(bar).toContainText('projection=rs-iot-edge@3')
  await expect(bar).toContainText('托管 1')
  await expect(bar).toContainText(/最近同步\s*\d{2}:\d{2}/)
  const managedRow = page.locator('tbody tr', { hasText: 'wm-basic@2' })
  await expect(managedRow.getByRole('button', { name: '编辑' })).toBeDisabled()
  await expect(managedRow.getByRole('button', { name: '复刻' })).toBeVisible()
  await managedRow.getByRole('button', { name: '复刻' }).click()
  await expect.poll(() => cloned).toBe('wm-basic@2-local')
  await expect(page.locator('.toast.show')).toContainText('已复刻为 wm-basic@2-local')
  await managedRow.getByRole('button', { name: '解除托管' }).click()
  await expect(page.locator('.toast.show')).toContainText('已解除托管')
})

test('@T9 新建本地模型：基本信息 + 标签模板保存走 devmodel/set', async ({ page }) => {
  let sent: Record<string, unknown> = {}
  await page.route('**/api/v1/devmodel/set', async (r) => {
    sent = r.request().postDataJSON()
    await r.fulfill({ status: 200, contentType: 'application/json', body: '{"status":"ok"}' })
  })
  await page.goto('/models')
  await page.getByRole('button', { name: '新建模型' }).click()
  const drawer = page.getByRole('dialog', { name: '新建模型' })
  await expect(drawer).toBeVisible()
  await drawer.getByLabel('模型 ID').fill('my_meter@1')
  await drawer.getByLabel('显示名称').fill('我的表')
  await drawer.getByLabel('tag 1 名称').fill('flow')
  await drawer.getByLabel('tag 1 地址').fill('holding:0:f32:ABCD')
  await drawer.getByRole('button', { name: '添加标签' }).click()
  await drawer.getByRole('button', { name: '添加标签' }).count()
  await drawer.getByRole('button', { name: '保存' }).click()
  await expect.poll(() => sent.model_id).toBe('my_meter@1')
  expect((sent.tags as unknown[]).length).toBeGreaterThanOrEqual(1)
})

test('@T9 设备注册：批量升级 retarget 载荷与重启提示', async ({ page }) => {
  await page.route('**/api/v1/devmodels', (r) =>
    r.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({ ...models, 'wm-basic@3': { ...models['wm-basic@2'], model_id: 'wm-basic@3' } }),
    }),
  )
  let req: Record<string, unknown> = {}
  await page.route('**/api/v1/devreg/retarget', async (r) => {
    req = r.request().postDataJSON()
    await r.fulfill({ status: 200, contentType: 'application/json', body: '{"status":"ok","restart_required":true,"retargeted":1}' })
  })
  await page.goto('/models')
  await page.getByRole('tab', { name: /设备注册/ }).click()
  await expect(page.locator('tbody')).toContainText('dev_wm1')
  await page.getByRole('button', { name: '批量升级向导' }).click()
  await page.getByLabel('源模型').selectOption('wm-basic@2')
  await page.getByLabel('目标模型').selectOption('wm-basic@3')
  await page.getByRole('button', { name: '执行升级' }).click()
  await expect.poll(() => req.from_model).toBe('wm-basic@2')
  expect(req.to_model).toBe('wm-basic@3')
  await expect(page.locator('.toast.show')).toContainText('运行中实例需重启')
})
