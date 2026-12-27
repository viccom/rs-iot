// frontend-v2/e2e/integrations.spec.ts
import { expect, test, type Page } from '@playwright/test'

const mole = {
  id: 'mole',
  name: 'mole 反代',
  mark: 'MOLE',
  category: '反代',
  description: '把本机服务映射到公网子域名',
  state: 'running',
  summary: '2 条隧道在线',
  version: '0.9.0',
  runtime_mode: 'sidecar',
  configured: true,
  capabilities: ['tunnel'],
  probes: [{ id: 'server', state: 'ok', summary: 'connected' }],
  security: { all_passed: false, items: [{ id: 'tls', label: 'TLS 校验', passed: false, detail: '未开启' }] },
  actions: [
    { id: 'start', label: '启动', available: true },
    { id: 'stop', label: '停止', available: true, danger: true },
    { id: 'restart', label: '重启', available: false, reason: '未配置服务端' },
  ],
  // FIX2/C2：后端 manifest/status 的 panels 是 PanelSpec[]（id/label/type/endpoint）
  panels: [{ id: 'tunnels', label: '隧道', type: 'table', endpoint: '/api/v1/integrations/{id}/view/tunnels' }],
}
const vnt = { ...mole, id: 'vnt2', name: 'vnt2 VPN', mark: 'VNT', state: 'not_configured', description: '点对点 VPN', configured: false, summary: '', security: { all_passed: true, items: [] }, panels: [] }

const detail = {
  manifest: {
    schema_version: 1,
    id: 'mole',
    name: 'mole 反代',
    config_schema: [
      { section: '连接', fields: [
        { key: 'server', label: '服务端', type: 'string', required: true, help: 'wss://…' },
        // FIX1/A3：后端字段词汇含 select / textarea（src/integration/mod.rs），须按类型渲染
        { key: 'runtime_mode', label: '运行方式', type: 'select', options: ['delegated', 'managed'], default: 'delegated' },
        { key: 'note', label: '备注', type: 'textarea' },
      ] },
      { section: '隧道', fields: [{ key: 'subdomain', label: '子域名', type: 'string' }] },
    ],
    secrets: ['server_token'],
    actions: mole.actions,
    panels: [{ id: 'tunnels', label: '隧道', type: 'table', endpoint: '/api/v1/integrations/{id}/view/tunnels' }],
    logs: { target: 'integration:mole' },
  },
  status: mole,
  config: { server: 'wss://mole.example', subdomain: 'edge', runtime_mode: 'delegated', note: 'n1', server_token_configured: true },
}

async function mockAll(page: Page) {
  const routes: [string, unknown][] = [
    ['**/api/v1/plugins', { sources: [], sinks: [], schema_version: 1, schemas: [], capabilities: { integrations_actions: true } }],
    ['**/api/v1/integrations', { integrations: [mole, vnt] }],
    ['**/api/v1/integrations/mole/logs*', { logs: [{ ts: '2026-12-26T03:00:00Z', level: 'INFO', message: 'tunnel up' }] }],
    ['**/api/v1/integrations/mole/view/tunnels', { tunnels: [{ name: 'web', domain: 'iot.example', state: 'online', target: '127.0.0.1:18081' }], state: 'ok' }],
    ['**/api/v1/integrations/mole/actions/*', { status: 'ok' }],
    ['**/api/v1/integrations/mole/config', { status: 'ok', config: { server: 'wss://mole.example', subdomain: 'new', server_token_configured: true } }],
    ['**/api/v1/integrations/mole', detail],
  ]
  for (const [p, body] of routes) {
    await page.route(p, (r) => r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(body) }))
  }
}

test.beforeEach(async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('webhmi_token', 'e2e')
    localStorage.setItem('webhmi_user', 'admin')
    // FakeES：集成页 SSE integration 帧由测试手动注入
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

test('@T12 集成卡片 + 状态筛选', async ({ page }) => {
  await page.goto('/integrations')
  await expect(page.locator('.int-card:not(.future)')).toHaveCount(2)
  await page.getByRole('button', { name: /未配置/ }).click()
  await expect(page.locator('.int-card:not(.future)')).toHaveCount(1)
  await expect(page.locator('.int-card:not(.future)')).toContainText('vnt2 VPN')
  await page.getByRole('button', { name: /全部/ }).click()
})

test('@T12 详情抽屉五页签：配置 secret 只写、动作可用性、日志、隧道', async ({ page }) => {
  let put: Record<string, unknown> = {}
  await page.route('**/api/v1/integrations/mole/config', async (r) => {
    put = r.request().postDataJSON()
    await r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ status: 'ok', config: { server: 'wss://mole.example', subdomain: 'new' } }) })
  })
  await page.goto('/integrations')
  await page.locator('.int-card', { hasText: 'mole 反代' }).click()
  const drawer = page.getByRole('dialog', { name: /mole 反代/ })
  await expect(drawer).toBeVisible()
  await expect(drawer.locator('.int-sec-row.bad')).toContainText('TLS 校验')

  // 配置页：secret 输入为空，填写子域名并保存
  await drawer.getByRole('tab', { name: '配置' }).click()
  await expect(drawer.getByLabel('server_token（secret）')).toHaveValue('')
  await drawer.getByLabel('子域名').fill('new')
  // FIX1/A3：select 渲染为下拉（不是自由文本），textarea 渲染为多行
  const mode = drawer.getByLabel('运行方式')
  await expect(mode).toHaveJSProperty('tagName', 'SELECT')
  await expect(mode.locator('option')).toHaveText(['delegated', 'managed'])
  await mode.selectOption('managed')
  await expect(drawer.getByLabel('备注')).toHaveJSProperty('tagName', 'TEXTAREA')
  await drawer.getByLabel('备注').fill('n2')
  await drawer.getByRole('button', { name: '保存配置' }).click()
  await expect.poll(() => put.subdomain).toBe('new')
  expect('server_token' in put).toBe(false)
  // RV-02：不回传脱敏回显字段（*_configured）等 manifest 未知键
  expect('server_token_configured' in put).toBe(false)
  expect(put.runtime_mode).toBe('managed')
  expect(put.note).toBe('n2')

  // 运行页：声明式面板（tunnels table）+ 子域名 + 不可用动作原因；危险动作需确认
  await drawer.getByRole('tab', { name: '运行' }).click()
  await expect(drawer.locator('.int-subdomain')).toContainText('iot.example')
  await expect(drawer.locator('table')).toContainText('web')
  await expect(drawer.locator('table')).toContainText('127.0.0.1:18081')
  await expect(drawer.getByRole('button', { name: '重启' })).toBeDisabled()
  await expect(drawer.locator('.note.warn')).toContainText('未配置服务端')
  await drawer.getByRole('button', { name: '停止' }).click()
  const confirm = page.getByRole('dialog', { name: /确认执行 stop/ })
  await expect(confirm).toBeVisible()
  await confirm.getByRole('button', { name: '取消' }).click()
  await expect(confirm).toBeHidden()

  // 日志页
  await drawer.getByRole('tab', { name: '日志' }).click()
  await expect(drawer.locator('.stream')).toContainText('tunnel up')

  // 清单页
  await drawer.getByRole('tab', { name: '清单' }).click()
  await expect(drawer.locator('pre.preview')).toContainText('config_schema')
})

test('@FIX2 vnt2 多面板（peers/routes/config）按声明式类型渲染；集成 SSE 帧刷新详情', async ({ page }) => {
  const vntDetail = {
    manifest: {
      schema_version: 1,
      id: 'vnt2',
      name: 'vnt2 VPN',
      config_schema: [],
      secrets: [],
      actions: [{ id: 'start', label: '启动', available: true }],
      panels: [
        { id: 'peers', label: '对端', type: 'table', endpoint: '/api/v1/integrations/{id}/view/peers' },
        { id: 'routes', label: '路由', type: 'table', endpoint: '/api/v1/integrations/{id}/view/routes' },
        { id: 'config', label: '生效配置', type: 'kv', endpoint: '/api/v1/integrations/{id}/view/config' },
      ],
    },
    status: { ...vnt, probes: [], version: '2.0.11' },
    config: { web_addr: '127.0.0.1:19099' },
  }
  await page.route('**/api/v1/integrations/vnt2', (r) => r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(vntDetail) }))
  await page.route('**/api/v1/integrations/vnt2/view/peers', (r) =>
    r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ instance: 'default.toml', peers: [{ name: 'laptop', ip: '10.26.0.21', online: true, mode: 'relay', rtt: '12 ms', loss: '0%' }] }) }),
  )
  await page.route('**/api/v1/integrations/vnt2/view/routes', (r) =>
    r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ instance: 'default.toml', routes: [{ network: '10.26.0.0/24', dev: 'vnt0' }] }) }),
  )
  await page.route('**/api/v1/integrations/vnt2/view/config', (r) =>
    r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ instance: 'default.toml', config_toml: '[instance]\nname = "demo"' }) }),
  )

  await page.goto('/integrations')
  await page.locator('.int-card', { hasText: 'vnt2 VPN' }).click()
  const drawer = page.getByRole('dialog', { name: /vnt2 VPN/ })
  await expect(drawer).toBeVisible()
  await expect(drawer.getByText('原生控制台')).toBeVisible()
  await expect(drawer).toContainText('http://127.0.0.1:19099')
  await drawer.getByRole('tab', { name: '运行' }).click()
  // 三面板全部拉取并渲染：peers 表 / routes 表 / config kv
  await expect(drawer.locator('table').nth(0)).toContainText('laptop')
  await expect(drawer.locator('table').nth(0)).toContainText('relay')
  await expect(drawer.locator('table').nth(1)).toContainText('10.26.0.0/24')
  await expect(drawer.locator('.stat-list')).toContainText('[instance]')

  // SSE integration 帧：toast 摘要 + 自动刷新详情
  let detailCalls = 0
  await page.route('**/api/v1/integrations/vnt2', (r) => {
    detailCalls++
    return r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(vntDetail) })
  })
  await page.evaluate(() => {
    const es = (window as unknown as { __es: { listeners: Record<string, (e: MessageEvent) => void> } }).__es
    es.listeners.integration({
      data: JSON.stringify({ kind: 'integration', id: 'vnt2', event: 'action', action: 'start', ok: true, summary: '实例已启动' }),
    } as MessageEvent)
  })
  await expect(page.locator('.toast.show')).toContainText('实例已启动')
  await expect.poll(() => detailCalls).toBeGreaterThan(0)
})

test('@FIX2 能力位 integrations_actions=false：动作禁用并给原因', async ({ page }) => {
  await page.route('**/api/v1/plugins', (r) =>
    r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ sources: [], sinks: [], schema_version: 1, schemas: [], capabilities: { integrations_actions: false } }) }),
  )
  await page.goto('/integrations')
  await page.locator('.int-card', { hasText: 'mole 反代' }).click()
  const drawer = page.getByRole('dialog', { name: /mole 反代/ })
  await drawer.getByRole('tab', { name: '运行' }).click()
  await expect(drawer.locator('.note.warn')).toContainText('integrations_actions=false')
  await expect(drawer.getByRole('button', { name: '启动' })).toBeDisabled()
})

test('@FIX4 集成：插件规范抽屉 + 机制说明卡 + 测试连接', async ({ page }) => {
  await page.goto('/integrations')
  await expect(page.locator('.int-flow')).toContainText('集成清单（manifest）')
  await expect(page.locator('.int-flow')).toContainText('统一壳层渲染')
  await page.getByRole('button', { name: '集成插件规范' }).click()
  const spec = page.getByRole('dialog', { name: /集成插件规范/ })
  await expect(spec).toBeVisible()
  await expect(spec).toContainText('2. 集成清单（manifest）字段')
  await expect(spec).toContainText('config_schema')
  await expect(spec.locator('pre.preview')).toContainText('server_token')
  await spec.locator('.drawer-f').getByRole('button', { name: '关闭' }).click()

  // 测试连接：打开详情 → 配置页 → 测试连接 → 重拉详情并把探针/门禁落到测试盒
  await page.locator('.int-card', { hasText: 'mole 反代' }).click()
  const drawer = page.getByRole('dialog', { name: /mole 反代/ })
  await drawer.getByRole('tab', { name: '配置' }).click()
  await drawer.getByRole('button', { name: '测试连接' }).click()
  const box = drawer.getByTestId('int-test-box')
  await expect(box).toContainText('server')
  await expect(box).toContainText('安全门禁')
})
