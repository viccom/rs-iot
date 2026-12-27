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

test('@T10 本地脚本表只列本地脚本；托管包在「已安装托管包」Tab 管理', async ({ page }) => {
  await page.goto('/scripts')
  // FIX6：/lua/scripts 混有托管包目录，本地 Tab 只列真本地脚本（计数 1），托管包不混入
  await expect(page.locator('.tabs .tab', { hasText: '本地脚本' })).toContainText('1')
  await expect(page.locator('tbody tr', { hasText: 'cx_power' })).toBeVisible()
  await expect(page.locator('tbody tr', { hasText: 'hub_meter' })).toHaveCount(0)
  await page.locator('.tabs .tab', { hasText: '已安装托管包' }).click()
  const hubRow = page.locator('tbody tr', { hasText: 'hub_meter' })
  await expect(hubRow).toBeVisible()
  await expect(hubRow.getByRole('button', { name: '详情' })).toBeVisible()
  await expect(hubRow.getByRole('button', { name: '解除托管' })).toBeVisible()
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
  // FIX4：解除托管二次确认
  await page.locator('tbody tr', { hasText: 'hub_meter' }).getByRole('button', { name: '解除托管' }).click()
  const detachModal = page.getByRole('dialog', { name: /解除托管（原地）/ })
  await expect(detachModal.locator('.note.warn')).toContainText('这是高级动作')
  await detachModal.getByRole('button', { name: '确认解除托管' }).click()
  await expect.poll(() => detached).toContain('/lua/packages/hub_meter/detach')
  await page.locator('tbody tr', { hasText: 'hub_meter' }).getByRole('button', { name: '复刻' }).click()
  await page.getByLabel('新脚本名').fill('hub_meter_local')
  await page.getByRole('button', { name: '复刻', exact: true }).last().click()
  await expect.poll(() => cloned.new_name).toBe('hub_meter_local')
})

test('@FIX4 本地脚本：搜索 + 角色提示（缺必需函数拦截保存）', async ({ page }) => {
  await page.route('**/api/v1/lua/script?name=*', (r) =>
    r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ name: 'cx_power', content: '-- @role collector\nlocal x = 1\n' }) }),
  )
  await page.goto('/scripts')
  await page.getByLabel('搜索脚本').fill('cx')
  await expect(page.locator('tbody tr')).toHaveCount(1)
  await expect(page.locator('tbody')).toContainText('cx_power')
  // FIX6：托管脚本 hub_meter 不在本地 Tab 的搜索面内
  await page.getByLabel('搜索脚本').fill('hub')
  await expect(page.locator('tbody')).not.toContainText('hub_meter')
  await expect(page.locator('.muted-box')).toBeVisible()
  await page.getByLabel('搜索脚本').fill('')
  await page.locator('tbody tr', { hasText: 'cx_power' }).getByRole('button', { name: '编辑' }).click()
  const drawer = page.getByRole('dialog', { name: /脚本 · cx_power/ })
  await expect(drawer).toContainText('缺少 collector 必需函数：collect()')
  await drawer.getByRole('button', { name: '保存', exact: true }).click()
  await expect(page.locator('.toast.show')).toContainText('缺少 collector 必需函数')
})

test('@FIX4 编辑器：关联实例 → 运行反馈四页签（日志/实时数据/告警/通讯报文）', async ({ page }) => {
  await page.route('**/api/v1/inst/roster', (r) =>
    r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify([{ inst_id: 'cx_power', app_code: 'luaTransform', app_type: 'south', state: 'running', devices: [] }]) }),
  )
  await page.route('**/api/v1/rtdatas*', (r) =>
    r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ dev_wm1: { flow: [1700000000, '10:00:00', 1.25] } }) }),
  )
  await page.route('**/api/v1/alarms*', (r) =>
    r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify([{ key: 'k1', level: 'warn', source: 'cx_power', message: '阈值告警', ts: '2026-12-26T03:00:00Z' }]) }),
  )
  await page.route('**/api/v1/logs/recent*', (r) => {
    const url = r.request().url()
    if (url.includes('target=io_trace')) {
      return r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify([{ ts: '2026-12-26T03:00:00Z', level: 'TRACE', target: 'io_trace', message: '', fields: { dir: 'tx', hex: '01 03' } }]) })
    }
    return r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify([{ ts: '2026-12-26T03:00:00Z', level: 'INFO', message: 'script log ok' }]) })
  })
  await page.goto('/scripts')
  await page.locator('tbody tr', { hasText: 'cx_power' }).getByRole('button', { name: '编辑' }).click()
  const drawer = page.getByRole('dialog', { name: /脚本 · cx_power/ })
  // 已从 referenced_by 预选关联实例 cx_power → 日志页签加载
  await expect(drawer.locator('.stream')).toContainText('script log ok')
  await drawer.getByRole('tab', { name: '实时数据' }).click()
  await expect(drawer.locator('tbody')).toContainText('dev_wm1.flow')
  await expect(drawer.locator('tbody')).toContainText('1.25')
  await drawer.getByRole('tab', { name: '告警' }).click()
  await expect(drawer.locator('tbody')).toContainText('阈值告警')
  await drawer.getByRole('tab', { name: '通讯报文' }).click()
  await expect(drawer.locator('tbody')).toContainText('01 03')
})

test('@FIX4 新建测试实例：跳转实例页并预填 app_code/role/script', async ({ page }) => {
  await page.goto('/scripts')
  await page.locator('tbody tr', { hasText: 'cx_power' }).getByRole('button', { name: '编辑' }).click()
  const drawer = page.getByRole('dialog', { name: /脚本 · cx_power/ })
  await drawer.getByRole('button', { name: '新建测试实例' }).click()
  await expect(page).toHaveURL(/\/instances\?new=luaTransform/)
  const form = page.getByRole('dialog', { name: '新建实例' })
  await expect(form).toBeVisible()
  await expect(form.getByLabel('插件', { exact: true })).toHaveValue('luaTransform')
  await expect(form.getByLabel('角色', { exact: true })).toHaveValue('transform')
  await expect(form.getByLabel('脚本目录名')).toHaveValue('cx_power')
})

test('@FIX4 托管包：源状态条同步 + 角色筛选 + 详情抽屉（声明/文件完整性）', async ({ page }) => {
  const syncs: unknown[] = []
  await page.route('**/api/v1/lua/packages/sync', async (r) => {
    syncs.push(r.request().postDataJSON())
    await r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ dry_run: false, applied: [{ id: 'viccom/meter' }], skipped: [], failed: [], warnings: [] }) })
  })
  await page.route('**/api/v1/lua/packages/hub_meter', (r) =>
    r.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({
        install_name: 'hub_meter', id: 'viccom/meter', version: '1.2.0', channel: 'stable', kind: 'script', roles: ['collector'],
        source: 'hub', trust: 'signed', artifact_sha256: 'abcdef1234567890', manifest_sha256: 'fedcba0987654321',
        modified: false, referenced_by: ['mb1'], manifest: { name: 'Modbus 表计采集', description: '采集 Modbus 表计', permissions: ['link', 'data'] },
        files: { 'main.lua': '1111111111111111', 'manifest.json': '2222222222222222' },
      }),
    }),
  )
  await page.goto('/scripts')
  await page.getByRole('tab', { name: /已安装托管包/ }).click()
  await expect(page.locator('.source-bar')).toContainText('已安装的托管包')
  await page.getByRole('button', { name: '同步' }).click()
  await expect.poll(() => syncs.length).toBe(1)
  await expect(page.locator('.toast.show')).toContainText('同步完成')
  await expect(page.locator('.chip', { hasText: 'collector' })).toContainText('1')
  await page.locator('tbody tr', { hasText: 'hub_meter' }).getByRole('button', { name: '详情' }).click()
  const drawer = page.getByRole('dialog', { name: /Modbus 表计采集/ })
  await expect(drawer).toBeVisible()
  await expect(drawer).toContainText('声明')
  await expect(drawer).toContainText('mb1')
  await expect(drawer).toContainText('main.lua')
  await expect(drawer).toContainText('111111111111')
  await expect(drawer.getByRole('button', { name: '重载引用实例' })).toBeVisible()
  await expect(drawer.getByRole('button', { name: '解除托管' })).toBeVisible()
})
