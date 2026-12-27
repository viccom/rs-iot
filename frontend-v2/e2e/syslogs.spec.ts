// frontend-v2/e2e/syslogs.spec.ts
import { expect, test, type Page } from '@playwright/test'

async function mockAll(page: Page) {
  const routes: [string, unknown][] = [
    ['**/api/v1/logs/recent*', [{ ts: '2026-12-26T03:00:00Z', level: 'INFO', target: 'rs_iot::pipeline', message: 'snapshot line ok' }]],
    ['**/api/v1/inst/roster', [{ inst_id: 'mb1', app_code: 'modbusClient', app_type: 'south', state: 'running', devices: [] }]],
  ]
  for (const [p, body] of routes) {
    await page.route(p, (r) => r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(body) }))
  }
}

test.beforeEach(async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('webhmi_token', 'e2e')
    localStorage.setItem('webhmi_user', 'admin')
    // fake EventSource：记录实例，测试内手动发帧
    class FakeES {
      listeners: Record<string, (e: MessageEvent) => void> = {}
      onerror: ((e: Event) => void) | null = null
      constructor(public url: string) {
        ;(window as unknown as { __es: FakeES }).__es = this
      }
      addEventListener(t: string, fn: (e: MessageEvent) => void) {
        this.listeners[t] = fn
      }
      close() {}
    }
    ;(window as unknown as { EventSource: unknown }).EventSource = FakeES
  })
  await mockAll(page)
})

test('@T8 系统日志：快照 + 订阅 SSE 新增帧 + 级别过滤', async ({ page }) => {
  await page.goto('/syslogs')
  await expect(page.locator('.stream')).toContainText('snapshot line ok')
  // CLOSE-1：快照窗口与后端 ring 容量对齐（2000），页面只渲染最近 500
  await expect(page.locator('.cell-sub').filter({ hasText: '内存快照最多 2000 条' })).toBeVisible()

  await page.getByRole('button', { name: '订阅' }).click()
  await page.evaluate(() => {
    const es = (window as unknown as { __es: { listeners: Record<string, (e: MessageEvent) => void> } }).__es
    es.listeners.log({ data: JSON.stringify({ ts: '2026-12-26T03:00:01Z', level: 'WARN', message: 'live warn frame' }) } as MessageEvent)
  })
  await expect(page.locator('.stream')).toContainText('live warn frame')

  await page.getByRole('button', { name: 'WARN' }).click()
  await expect(page.locator('.stream')).not.toContainText('snapshot line ok')
  await expect(page.locator('.stream')).toContainText('live warn frame')
})
