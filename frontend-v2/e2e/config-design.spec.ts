// frontend-v2/e2e/config-design.spec.ts
import { expect, test } from '@playwright/test'

const config = {
  api_port: 20000,
  api_bind_host: '0.0.0.0',
  hwid: 'eiot1653181e',
  jwt_secret: 'dev-secret',
  lux: { resp: '127.0.0.1:20001', data_dir: './data/lux' },
  history: { enabled: true, retention_days: 30, max_memory_mb: 256 },
  lua: { scripts_dir: 'scripts', catalog_url: 'https://hub.example/catalog', catalog_token: 'tok-secret', publishers: ['viccom'] },
  devmodel_catalog_url: 'https://models.example',
  devmodel_catalog_token: 'tok2',
  devmodel_projection: 'rs-iot-edge@3',
  mqtt: { host: '' },
  log: { level: 'info', dir: './logs' },
  bridge: { enabled: false },
}

test.beforeEach(async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('webhmi_token', 'e2e')
    localStorage.setItem('webhmi_user', 'admin')
  })
  await page.route('**/api/v1/config', (r) => r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(config) }))
})

test('@T13 系统配置：五组只读、敏感项脱敏、弱密钥警示', async ({ page }) => {
  await page.goto('/config')
  for (const title of ['服务', '存储', '脚本与包', '设备模型平台', '北向与日志']) {
    await expect(page.locator('.card-h', { hasText: title })).toBeVisible()
  }
  await expect(page.locator('.card', { hasText: '服务' })).toContainText('eiot1653181e')
  await expect(page.locator('.card', { hasText: '脚本与包' })).toContainText('***（脱敏）')
  const body = await page.locator('body').innerText()
  expect(body).not.toContain('tok-secret')
  expect(body).not.toContain('dev-secret')
  await expect(page.locator('.note.warn')).toContainText('弱 JWT 密钥')
})

test('@T13 设计规范：令牌色块、对比度实算、组件样例', async ({ page }) => {
  await page.goto('/design')
  await expect(page.locator('.swatch')).toHaveCount(12)
  await expect(page.locator('.swatch', { hasText: '主色' })).toContainText('#1f4e8c')
  const contrastRows = page.locator('.card', { hasText: '对比度（实算）' }).locator('tbody tr')
  await expect(contrastRows).toHaveCount(4)
  await expect(contrastRows.first()).toContainText('通过')
  await expect(page.locator('.demo-row').first()).toContainText('主操作')
  // 深色下令牌切换（色块值随主题变化）
  await page.getByRole('button', { name: '切换主题' }).click()
  await expect(page.locator('.app')).toHaveAttribute('data-theme', 'dark')
  await expect(page.locator('.swatch', { hasText: '主色' })).toContainText('#6ea8f0')
})
