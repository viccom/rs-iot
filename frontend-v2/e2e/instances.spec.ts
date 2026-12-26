// frontend-v2/e2e/instances.spec.ts
// T6：角色/协议族/状态/搜索过滤、外部实例一次性 token、删除级联确认、详情日志。
import { expect, test, type Page } from '@playwright/test'

const roster = [
  { inst_id: 'mb_gateway', app_code: 'modbusClient', app_type: 'south', state: 'running', app_config: { endpoint: '10.0.0.5:502', period: 2 }, devices: [{ devid: 'dev_wm1', bind: { slave_id: '1' } }] },
  { inst_id: 'ua_meters', app_code: 'opcuaClient', app_type: 'south', state: 'running', app_config: { endpoint: 'opc.tcp://10.0.0.9:4840', period: 2 }, devices: [] },
  { inst_id: 's7_line1', app_code: 's7Client', app_type: 'south', state: 'stopped', app_config: { endpoint: '10.0.0.7:102' }, devices: [] },
  { inst_id: 'cx_power', app_code: 'luaTransform', app_type: 'south', state: 'running', app_config: { period: 1 }, devices: [] },
  { inst_id: 'mqtt_out', app_code: 'luaNorth', app_type: 'north', state: 'running', app_config: { broker: 'tcp://10.0.0.3:1883' }, devices: [] },
  { inst_id: 'ext1', app_code: 'sidecarClient', app_type: 'south', host_kind: 'external', state: 'stopped', app_config: {}, devices: [] },
]

async function mockAll(page: Page) {
  const bodies: [string, unknown][] = [
    ['**/api/v1/inst/roster', roster],
    ['**/api/v1/plugins', { sources: ['modbusClient', 'opcuaClient', 's7Client', 'sidecarClient'], sinks: ['luaNorth'], schema_version: 1, schemas: [{ app_code: 'modbusClient', fields: [{ key: 'endpoint', label: 'TCP 端点', type: 'string' }, { key: 'period', label: '采集周期(秒)', type: 'number', default: 2 }] }] }],
    ['**/api/v1/devmodels', { m1: { model_id: 'wm-basic@1', vendor: 'viccom', params: ['hbase'], param_specs: { hbase: { default: '0' } }, tags: [] } }],
    ['**/api/v1/devreg', { dev_wm1: { devid: 'dev_wm1', model: 'wm-basic@1', params: { hbase: '0' }, overrides: {}, desc: null } }],
    ['**/api/v1/logs/recent*', [{ ts: '2026-12-26T03:00:00Z', level: 'INFO', message: 'tick ok', fields: { inst_id: 'mb_gateway' } }]],
    ['**/api/v1/inst/set', { status: 'ok', plugin_token: 'tok-once-1' }],
    ['**/api/v1/inst/delete', { status: 'deleted' }],
    ['**/api/v1/startinst', { status: 'ok' }],
    ['**/api/v1/stopinst', { status: 'ok' }],
    ['**/api/v1/devreg/set', { status: 'ok' }],
    ['**/api/v1/lua/reload*', { status: 'ok' }],
  ]
  for (const [pattern, body] of bodies) {
    await page.route(pattern, (route) =>
      route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(body) }),
    )
  }
}

test.beforeEach(async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('webhmi_token', 'e2e')
    localStorage.setItem('webhmi_user', 'admin')
  })
  await mockAll(page)
})

test('@T6 角色 Tab 计数 + 协议族/状态/搜索过滤', async ({ page }) => {
  await page.goto('/instances')
  const tabs = page.getByRole('tab')
  await expect(tabs.nth(0)).toContainText('采集')
  await expect(tabs.nth(0).locator('.tag')).toHaveText('3')
  await expect(tabs.nth(1).locator('.tag')).toHaveText('1')
  await expect(tabs.nth(3).locator('.tag')).toHaveText('1')

  // 采集 Tab 默认：3 条
  await expect(page.locator('tbody tr')).toHaveCount(3)
  await expect(page.locator('.cell-sub', { hasText: '个采集实例' })).toContainText('3 / 3')

  // 协议族：西门子 → 只剩 s7_line1
  await page.getByRole('button', { name: '西门子' }).click()
  await expect(page.locator('tbody tr')).toHaveCount(1)
  await expect(page.locator('tbody')).toContainText('s7_line1')

  // 状态：已停止（在西门子族内仍 1）
  await page.getByRole('button', { name: '已停止' }).click()
  await expect(page.locator('tbody tr')).toHaveCount(1)

  // 搜索：清家族+状态后按 opc.tcp
  await page.getByRole('button', { name: '全部', exact: true }).first().click()
  await page.getByRole('button', { name: '全部', exact: true }).last().click()
  await page.getByLabel('搜索实例').fill('opc.tcp')
  await expect(page.locator('tbody tr')).toHaveCount(1)
  await expect(page.locator('tbody')).toContainText('ua_meters')
})

test('@T6 新建外部实例：保存后 token 只显示一次', async ({ page }) => {
  await page.goto('/instances')
  await page.getByRole('button', { name: '新建实例' }).click()
  await expect(page.getByRole('dialog', { name: '新建实例' })).toBeVisible()
  await page.getByLabel('实例 ID').fill('ext_new')
  await page.getByLabel('插件', { exact: true }).selectOption('sidecarClient')
  await page.getByLabel('角色', { exact: true }).selectOption('external')
  await page.getByRole('button', { name: '保存' }).click()
  const modal = page.getByRole('dialog', { name: '外部插件一次性 token' })
  await expect(modal).toBeVisible()
  await expect(modal.locator('pre')).toHaveText('tok-once-1')
})

test('@T6 删除需勾选级联确认，确认后调用 inst/delete', async ({ page }) => {
  let deleted = ''
  await page.route('**/api/v1/inst/delete', async (route) => {
    deleted = route.request().postDataJSON().inst_id
    await route.fulfill({ status: 200, contentType: 'application/json', body: '{"status":"deleted"}' })
  })
  await page.goto('/instances')
  await page.locator('tbody tr', { hasText: 'mb_gateway' }).getByRole('button', { name: '删除' }).click()
  const modal = page.getByRole('dialog', { name: /删除实例 mb_gateway/ })
  await expect(modal).toBeVisible()
  const confirm = modal.getByRole('button', { name: '删除', exact: true })
  await expect(confirm).toBeDisabled()
  await modal.getByLabel('已知悉上述影响').check()
  await confirm.click()
  await expect.poll(() => deleted).toBe('mb_gateway')
  await expect(page.locator('.toast.show')).toContainText('已删除 mb_gateway')
})

test('@T6 详情抽屉运行日志 Tab 显示实例过滤日志', async ({ page }) => {
  await page.goto('/instances')
  await page.locator('tbody tr', { hasText: 'mb_gateway' }).getByRole('button', { name: '详情' }).click()
  const drawer = page.getByRole('dialog', { name: /实例详情/ })
  await expect(drawer).toBeVisible()
  await drawer.getByRole('tab', { name: '运行日志' }).click()
  await expect(drawer.locator('tbody')).toContainText('tick ok')
})

test('@FIX1/A1 新建加工实例：subscribe（string[]）逗号输入 → inst/set 收到字符串数组', async ({ page }) => {
  // 后端 FieldType rename_all=lowercase → 线上是 stringarray；表单须归一化为 string[] 再拆数组
  await page.route('**/api/v1/plugins', (r) =>
    r.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({
        sources: ['luaTransform'],
        sinks: [],
        schema_version: 1,
        schemas: [{ app_code: 'luaTransform', fields: [
          { key: 'script', label: '脚本目录名', type: 'string' },
          { key: 'period', label: 'on_timer 周期(秒)', type: 'number', default: 3 },
          { key: 'subscribe', label: '订阅模式', type: 'stringarray' },
        ] }],
      }),
    }),
  )
  let body: { object?: { app_config?: Record<string, unknown> } } | null = null
  await page.route('**/api/v1/inst/set', async (r) => {
    body = r.request().postDataJSON()
    await r.fulfill({ status: 200, contentType: 'application/json', body: '{"status":"ok"}' })
  })
  await page.goto('/instances')
  await page.getByRole('button', { name: '新建实例' }).click()
  const dlg = page.getByRole('dialog', { name: '新建实例' })
  await dlg.getByLabel('实例 ID').fill('cx_fix')
  await dlg.getByLabel('角色', { exact: true }).selectOption('transform')
  await dlg.getByLabel('订阅模式').fill('dev_em1, dev_em2.*')
  await dlg.getByRole('button', { name: '保存' }).click()
  await expect.poll(() => body?.object?.app_config?.subscribe).toEqual(['dev_em1', 'dev_em2.*'])
  expect(body!.object!.app_config!.period).toBe(3)
})

test('@FIX1/A2 按模型新建并绑定：新设备 bind 带 collect_group / interval_ms / slave_id 默认值', async ({ page }) => {
  const devBodies: { devid: string; model: string }[] = []
  let instBody: { object?: { devices?: { devid: string; bind: Record<string, string> }[] } } | null = null
  await page.route('**/api/v1/devreg/set', async (r) => {
    devBodies.push(r.request().postDataJSON())
    await r.fulfill({ status: 200, contentType: 'application/json', body: '{"status":"ok"}' })
  })
  await page.route('**/api/v1/inst/set', async (r) => {
    instBody = r.request().postDataJSON()
    await r.fulfill({ status: 200, contentType: 'application/json', body: '{"status":"ok"}' })
  })
  await page.goto('/instances')
  await page.getByRole('button', { name: '新建实例' }).click()
  const dlg = page.getByRole('dialog', { name: '新建实例' })
  await dlg.getByLabel('实例 ID').fill('mb_fix')
  // 采集默认插件是 sources 首个（modbusClient），不是混排后的 luaNorth；显式把 period 设为 2 → interval_ms 2000
  await expect(dlg.getByLabel('插件', { exact: true })).toHaveValue('modbusClient')
  await dlg.getByLabel('采集周期(秒)').fill('2')
  await dlg.getByRole('button', { name: '按模型新建并绑定' }).click()
  await expect(dlg.getByLabel('设备模型')).toHaveValue('wm-basic@1')
  await dlg.getByLabel('数量').fill('2')
  await expect(dlg.locator('.note', { hasText: '将新建' })).toContainText('将新建 2 台设备并绑定')
  await dlg.getByRole('button', { name: '保存' }).click()
  await expect.poll(() => devBodies.length).toBe(2)
  expect(devBodies.map((d) => d.devid)).toEqual(['dev_1', 'dev_2'])
  expect(devBodies[0].model).toBe('wm-basic@1')
  await expect.poll(() => instBody?.object?.devices?.length).toBe(2)
  expect(instBody!.object!.devices![0].bind).toEqual({ slave_id: '1', collect_group: 'group1', interval_ms: '2000' })
})

test('@FIX1/A6 编辑「保存并重载」：/lua/reload 400（非 Lua 实例）时 toast 明示重载未执行，不静默', async ({ page }) => {
  await page.route('**/api/v1/lua/reload*', (r) =>
    r.fulfill({ status: 400, contentType: 'application/json', body: JSON.stringify({ error: { code: 'bad_request', message: '非 Lua 实例，不支持 reload' } }) }),
  )
  await page.goto('/instances')
  await page.locator('tbody tr', { hasText: 'mb_gateway' }).getByRole('button', { name: '编辑' }).click()
  const dlg = page.getByRole('dialog', { name: /编辑实例/ })
  await dlg.getByRole('button', { name: '保存并重载' }).click()
  const toast = page.locator('.toast.show')
  await expect(toast).toContainText('已保存 mb_gateway')
  await expect(toast).toContainText('重载未执行')
  await expect(toast).toContainText('非 Lua 实例')
})
