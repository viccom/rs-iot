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

let secrets: { ref: string; masked: string }[] = []

test.beforeEach(async ({ page }) => {
  secrets = [
    { ref: 'secret:mqtt_pwd', masked: '****8f2a' },
    { ref: 'secret:onenet_key', masked: '****' },
  ]
  await page.addInitScript(() => {
    localStorage.setItem('webhmi_token', 'e2e')
    localStorage.setItem('webhmi_user', 'admin')
  })
  await page.route('**/api/v1/config', (r) => r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(config) }))
  await page.route('**/api/v1/sysinfo', (r) => r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ hwid: 'eiot1653181e', version: '20250123' }) }))
  await page.route('**/api/v1/user/checktoken', (r) => r.fulfill({ status: 200, contentType: 'application/json', body: '{"status":"ok","userId":"admin"}' }))
  await page.route('**/api/v1/secret/list', (r) => r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(secrets) }))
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
  // AUV2-I：版本来自 GET /sysinfo（服务卡片 + 顶栏）
  await expect(page.locator('.card', { hasText: '服务' })).toContainText('20250123')
  await expect(page.locator('.version-tag')).toHaveText('20250123')
  // AUV2-B：密钥库卡片只显示掩码
  const secCard = page.locator('.card', { hasText: '密钥库' })
  await expect(secCard.locator('tbody tr')).toHaveCount(2)
  await expect(secCard).toContainText('secret:onenet_key')
  await expect(secCard).toContainText('****8f2a')
})

test('AUV2-B 密钥库：新增（只写不回显）/ 轮换 / 删除二次确认', async ({ page }) => {
  const sets: { ref?: string; value?: string }[] = []
  await page.route('**/api/v1/secret/set', async (r) => {
    const body = r.request().postDataJSON()
    sets.push(body)
    secrets = [...secrets.filter((s) => s.ref !== body.ref), { ref: body.ref, masked: '****' + String(body.value).slice(-2) }]
    await r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ status: 'ok', ref: body.ref }) })
  })
  let deleted = ''
  await page.route('**/api/v1/secret?ref=*', async (r) => {
    deleted = decodeURIComponent(new URL(r.request().url()).searchParams.get('ref') || '')
    secrets = secrets.filter((s) => s.ref !== deleted)
    await r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ status: 'ok', ref: deleted }) })
  })
  await page.goto('/config')
  const secCard = page.locator('.card', { hasText: '密钥库' })
  await secCard.getByRole('button', { name: '新增密钥' }).click()
  const modal = page.getByRole('dialog', { name: '新增密钥' })
  await modal.getByLabel('引用 ref').fill('Bad-Ref')
  await modal.getByLabel('明文值（只写不回显）').fill('supersecret')
  await modal.getByRole('button', { name: '保存密钥' }).click()
  await expect(modal.locator('.note.warn')).toContainText('secret: 前缀')
  await modal.getByLabel('引用 ref').fill('secret:portal')
  await modal.getByRole('button', { name: '保存密钥' }).click()
  await expect.poll(() => sets.length).toBe(1)
  expect(sets[0]).toEqual({ ref: 'secret:portal', value: 'supersecret' })
  await expect(secCard).toContainText('secret:portal')
  const bodyText = await page.locator('body').innerText()
  expect(bodyText).not.toContain('supersecret')
  // 轮换：ref 只读
  const row = secCard.locator('tbody tr', { hasText: 'secret:portal' })
  await row.getByRole('button', { name: '轮换' }).click()
  const rot = page.getByRole('dialog', { name: '轮换密钥' })
  await expect(rot.getByLabel('引用 ref')).toHaveValue('secret:portal')
  await expect(rot.getByLabel('引用 ref')).toHaveAttribute('readonly', '')
  await rot.getByRole('button', { name: '取消' }).click()
  // 删除确认
  await row.getByRole('button', { name: '删除' }).click()
  const del = page.getByRole('dialog', { name: /删除平台密钥/ })
  await del.getByRole('button', { name: '删除密钥' }).click()
  await expect.poll(() => deleted).toBe('secret:portal')
  await expect(secCard.locator('tbody tr', { hasText: 'secret:portal' })).toHaveCount(0)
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
