// frontend-v2/e2e/alarms.spec.ts
import { expect, test, type Page } from '@playwright/test'

const alarms = [
  { key: 'dev_gm1.cx_flow_when_closed', level: 'error', source: 'cx_gas', devid: 'dev_gm1', message: '阀门关闭但流量 26.707 m³/h', ts: '2026-12-26T03:00:02Z', first_ts: '2026-12-26T02:59:00Z', count: 4 },
  { key: 'dev_gm2.cx_flow_when_closed', level: 'error', source: 'cx_gas', devid: 'dev_gm2', message: '阀门关闭但流量 18.108 m³/h', ts: '2026-12-26T03:00:01Z', count: 4 },
  { key: 'dev_em2.cx_power_mismatch', level: 'warn', source: 'cx_power', devid: 'dev_em2', message: '功率不一致', ts: '2026-12-26T02:59:59Z', count: 1, ack_by: 'admin', ack_ts: '2026-12-26T03:00:30Z' },
]

async function mockAlarms(page: Page) {
  const routes: [string, unknown, number][] = [
    ['**/api/v1/alarms*', alarms, 200],
  ]
  for (const [p, body, status] of routes) {
    await page.route(p, (r) => r.fulfill({ status, contentType: 'application/json', body: JSON.stringify(body) }))
  }
  await page.route('**/api/v1/alarms/ack', (r) =>
    r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ status: 'ok', acknowledged: 1, unchanged: 0, missing: 0 }) }),
  )
  await page.route('**/api/v1/alarms?key=*', (r) => r.fulfill({ status: 200, contentType: 'application/json', body: '{"status":"ok"}' }))
}

test.beforeEach(async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('webhmi_token', 'e2e')
    localStorage.setItem('webhmi_user', 'admin')
  })
  await mockAlarms(page)
})

test('@T8 告警页：等级计数、筛选、行确认与批量确认、清除', async ({ page }) => {
  await page.goto('/alarms')
  await expect(page.locator('tbody tr')).toHaveCount(3)
  await expect(page.getByRole('button', { name: /P1 2/ })).toBeVisible()
  await expect(page.getByRole('button', { name: /P3 1/ })).toBeVisible()

  // 等级筛选 P1
  await page.getByRole('button', { name: /^P1/ }).click()
  await expect(page.locator('tbody tr')).toHaveCount(2)
  await page.getByRole('button', { name: /^P1/ }).click()

  // 确认态筛选：已确认只剩 1
  await page.getByRole('button', { name: '已确认' }).click()
  await expect(page.locator('tbody tr')).toHaveCount(1)
  await expect(page.locator('tbody')).toContainText('dev_em2.cx_power_mismatch')
  await page.getByRole('button', { name: '全部', exact: true }).last().click()

  // 行确认
  await page.locator('tbody tr', { hasText: 'dev_gm1' }).getByRole('button', { name: '确认' }).click()
  await expect(page.locator('.toast.show')).toContainText('已确认 1')

  // 批量确认：勾选两条（未确认）
  await page.getByLabel('选择 dev_gm1.cx_flow_when_closed').check()
  await page.getByLabel('选择 dev_gm2.cx_flow_when_closed').check()
  await expect(page.getByRole('button', { name: '批量确认' })).toBeEnabled()
  await page.getByRole('button', { name: '批量确认' }).click()
  await expect(page.locator('.toast.show')).toContainText('已确认')

  // 清除
  await page.locator('tbody tr', { hasText: 'dev_gm2' }).getByRole('button', { name: '清除' }).click()
  await expect(page.locator('.toast.show')).toContainText('已清除 dev_gm2.cx_flow_when_closed')
})

test('@T8 告警页：空态', async ({ page }) => {
  await page.route('**/api/v1/alarms*', (r) => r.fulfill({ status: 200, contentType: 'application/json', body: '[]' }))
  await page.goto('/alarms')
  await expect(page.locator('.muted-box')).toContainText('当前无活跃告警')
})
