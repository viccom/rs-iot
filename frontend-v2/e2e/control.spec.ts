// frontend-v2/e2e/control.spec.ts
import { expect, test, type Page } from '@playwright/test'

async function mockAll(page: Page) {
  const routes: [string, unknown][] = [
    ['**/api/v1/inst/roster', [{ inst_id: 'mb1', app_code: 'modbusClient', app_type: 'south', state: 'running', devices: [{ devid: 'dev_wm1' }] }]],
    ['**/api/v1/tags*', { 'dev_wm1.flow_set': { rw: 'rw' }, 'dev_wm1.flow': { rw: 'r' } }],
    ['**/api/v1/devmodels', { m1: { model_id: 'm1', vendor: null, model_no: null, category: null, desc: null, params: [], tags: [{ name: 'flow_set', data_type: 'f32', addr: 'holding:100:f32:ABCD' }] } }],
    ['**/api/v1/devreg', { dev_wm1: { devid: 'dev_wm1', model: 'm1', params: {}, overrides: {}, desc: null } }],
    ['**/api/v1/rtdatas*', { dev_wm1: { flow_set: [1, 't', 1.5] } }],
    ['**/api/v1/command/send', { status: 'ok', request_id: 'r9', acked: true }],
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

test('@T8 控制页：请求预览 → 二次确认 → 下发并记录会话操作', async ({ page }) => {
  let sent: { instance?: string; devid?: string; data?: string; ack?: boolean } = {}
  await page.route('**/api/v1/command/send', async (r) => {
    sent = r.request().postDataJSON()
    await r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ status: 'ok', request_id: 'r9', acked: true }) })
  })
  await page.goto('/control')
  await expect(page.getByLabel('目标实例')).toHaveValue('mb1')
  await expect(page.getByLabel('设备')).toHaveValue('dev_wm1')
  await expect(page.getByLabel('变量（仅可写）')).toHaveValue('flow_set')
  await expect(page.locator('pre.preview')).toContainText('holding:100:f32:ABCD')

  await page.getByLabel('写入值').fill('2.5')
  await page.locator('pre.preview').first().waitFor()
  await page.getByRole('button', { name: '预览并确认' }).click()
  const modal = page.getByRole('dialog', { name: '确认下发' })
  await expect(modal).toBeVisible()
  await modal.getByRole('button', { name: '确认执行' }).click()

  await expect(page.locator('.toast.show')).toContainText('成功（已收到写回执）')
  expect(sent.instance).toBe('mb1')
  expect(sent.devid).toBe('dev_wm1')
  expect(JSON.parse(String(sent.data))).toEqual({ address: 'holding:100:f32:ABCD', value: 2.5 })
  await expect(page.locator('table')).toContainText('写 flow_set=2.5')
})

test('@T8 控制页：下发指令 JSON 非法时给出可读错误', async ({ page }) => {
  await page.goto('/control')
  await page.getByRole('button', { name: '下发指令' }).click()
  await page.getByLabel('JSON 载荷').fill('{oops')
  await page.getByRole('button', { name: '预览并确认' }).click()
  await expect(page.locator('.note.warn[role="alert"]')).toContainText('JSON 解析失败')
})
