// frontend-v2/e2e/capabilities.spec.ts
// AUV2 A–J：后端已具备能力的前端实现 e2e（发现队列 / 密钥库 / stdlib / 包导入移除 / adopt·retire / devreg batch / trace / checktoken）。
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
  'free_m@1': {
    model_id: 'free_m@1', name: '空闲托管模型', vendor: 'viccom', model_no: null, category: 'water-meter', desc: null, params: [], tags: [],
    provenance: { source: 'dmp', source_id: 'free_m', source_version: '1', source_revision: 1, projection: 'rs-iot-edge@3', synced_at: 1, content_hash: 'h' },
  },
}
const devreg = {
  dev_wm1: { devid: 'dev_wm1', model: 'wm-basic@2', params: { hbase: '0' }, overrides: {}, desc: null },
}
const roster = [{ inst_id: 'mb_gateway', app_code: 'modbusClient', app_type: 'south', state: 'running', devices: [{ devid: 'dev_wm1' }] }]

async function baseMocks(page: Page) {
  const routes: [string, unknown][] = [
    ['**/api/v1/devmodels', models],
    ['**/api/v1/devreg', devreg],
    ['**/api/v1/inst/roster', roster],
    ['**/api/v1/rtdata/summary', { staleness_secs: 30, devices: [{ devid: 'dev_wm1', points: 1, last_ts: 1700000000, online: true, values: {} }] }],
    ['**/api/v1/sync/status', { models: [{ model_id: 'wm-basic@2', source: 'dmp', source_id: 'wm-basic', source_version: '2.0.0', source_revision: 2, projection: 'rs-iot-edge@3', synced_at: 1700000000, content_hash: 'h' }] }],
    ['**/api/v1/sysinfo', { hwid: 'eiot1653181e', version: '20250123' }],
    ['**/api/v1/config', { hwid: 'eiot1653181e', jwt_secret: '***' }],
    ['**/api/v1/user/checktoken', { status: 'ok', userId: 'admin' }],
  ]
  for (const [pattern, body] of routes) {
    await page.route(pattern, (r) => r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(body) }))
  }
}

test.beforeEach(async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('webhmi_token', 'e2e')
    localStorage.setItem('webhmi_user', 'admin')
  })
  await baseMocks(page)
})

// ── A 发现队列 ──
test('AUV2-A 发现队列：列表/过滤/勾选采纳（POST /discovery/adopt）/ 清空（POST /discovery/clear）', async ({ page }) => {
  let discoveries = [
    { devid: 'dev_env1', tag: 'co2', sample_value: '612', count: 128, first_ts: 1700000000, last_ts: 1700000100 },
    { devid: 'dev_pt1', tag: 'dp', sample_value: '0.42', count: 64, first_ts: 1700000000, last_ts: 1700000100 },
  ]
  await page.route('**/api/v1/discoveries*', (r) => r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(discoveries) }))
  let adoptBody: Record<string, unknown> = {}
  await page.route('**/api/v1/discovery/adopt', async (r) => {
    adoptBody = r.request().postDataJSON()
    discoveries = discoveries.filter((d) => d.tag !== 'co2')
    await r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ status: 'ok', merged: 1, swept: 1 }) })
  })
  let clearBody: Record<string, unknown> | null = null
  await page.route('**/api/v1/discovery/clear', async (r) => {
    clearBody = r.request().postDataJSON()
    discoveries = []
    await r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ status: 'ok', cleared: 1 }) })
  })

  await page.goto('/models')
  await page.getByRole('tab', { name: /发现队列/ }).click()
  await expect(page.locator('tbody tr')).toHaveCount(2)
  await expect(page.locator('tbody')).toContainText('dev_env1')
  await expect(page.locator('tbody')).toContainText('co2')
  // 采纳并建模（选中 1 条 → 默认本地模型 local_meter@1）
  await page.getByLabel('选择 dev_env1.co2').check()
  await expect(page.getByText('已选 1 条')).toBeVisible()
  await page.getByRole('button', { name: '采纳并建模' }).click()
  const adopt = page.getByRole('dialog', { name: '采纳未建模标签' })
  await expect(adopt).toBeVisible()
  await adopt.getByLabel('目标模型').selectOption('local_meter@1')
  await adopt.getByLabel('单位 1').fill('ppm')
  await adopt.getByLabel('描述 1').fill('二氧化碳')
  await adopt.getByRole('button', { name: '确认采纳（adopt）' }).click()
  await expect.poll(() => adoptBody.model_id).toBe('local_meter@1')
  expect(adoptBody.tags).toEqual([{ name: 'co2', data_type: 'u16', unit: 'ppm', desc: '二氧化碳' }])
  await expect(adopt).toBeHidden()
  await expect(page.locator('.toast.show')).toContainText('merged=1 · swept=1')
  await expect(page.locator('tbody tr')).toHaveCount(1)
  // 清空（全部设备）
  await page.getByRole('button', { name: '清空队列' }).click()
  const clearModal = page.getByRole('dialog', { name: '清空发现队列' })
  await clearModal.getByRole('button', { name: '清空队列' }).click()
  await expect.poll(() => clearBody).toEqual({})
  await expect(page.locator('tbody')).toContainText('发现队列为空')
})

test('AUV2-A 发现队列：新建本地模型（devmodel/set → adopt）与平台模型不可选', async ({ page }) => {
  await page.route('**/api/v1/discoveries*', (r) => r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify([
    { devid: 'dev_env1', tag: 'pm10', sample_value: '41', count: 9, first_ts: 1700000000, last_ts: 1700000100 },
  ]) }))
  const created: Record<string, unknown>[] = []
  await page.route('**/api/v1/devmodel/set', async (r) => {
    created.push(r.request().postDataJSON())
    await r.fulfill({ status: 200, contentType: 'application/json', body: '{"status":"ok"}' })
  })
  let adopted = ''
  await page.route('**/api/v1/discovery/adopt', async (r) => {
    adopted = r.request().postDataJSON().model_id
    await r.fulfill({ status: 200, contentType: 'application/json', body: '{"status":"ok","merged":1,"swept":1}' })
  })
  await page.goto('/models')
  await page.getByRole('tab', { name: /发现队列/ }).click()
  await page.locator('tbody tr', { hasText: 'pm10' }).getByRole('button', { name: '采纳' }).click()
  const adopt = page.getByRole('dialog', { name: '采纳未建模标签' })
  // 平台托管模型不在目标下拉里
  const opts = await adopt.getByLabel('目标模型').locator('option').allInnerTexts()
  expect(opts.some((o) => o.includes('wm-basic@2'))).toBe(false)
  await adopt.getByLabel('目标模型').selectOption('__new__')
  await adopt.getByLabel('新建本地模型 ID').fill('Bad ID')
  await adopt.getByRole('button', { name: '确认采纳（adopt）' }).click()
  await expect(adopt.locator('.note.warn')).toContainText('小写字母')
  await adopt.getByLabel('新建本地模型 ID').fill('demo_env_ext')
  await adopt.getByRole('button', { name: '确认采纳（adopt）' }).click()
  await expect.poll(() => adopted).toBe('demo_env_ext')
  expect(created[0]).toMatchObject({ model_id: 'demo_env_ext', params: [], tags: [] })
  await expect(adopt).toBeHidden()
})

// ── E 平台模型 adopt / retire ──
test('AUV2-E 模型：导入平台模型（校验/409/404/adopt）与退役（被引用阻断/无引用确认）', async ({ page }) => {
  const adoptBodies: Record<string, unknown>[] = []
  await page.route('**/api/v1/sync/adopt', async (r) => {
    adoptBodies.push(r.request().postDataJSON())
    await r.fulfill({ status: 200, contentType: 'application/json', body: '{"status":"ok","model_id":"local_meter@1"}' })
  })
  const retired: string[] = []
  await page.route('**/api/v1/sync/retire', async (r) => {
    retired.push(r.request().postDataJSON().model_id)
    await r.fulfill({ status: 200, contentType: 'application/json', body: '{"status":"ok","model_id":"free_m@1"}' })
  })
  await page.goto('/models')
  await page.getByRole('button', { name: '导入平台模型' }).click()
  const modal = page.getByRole('dialog', { name: '导入平台模型（sync/adopt）' })
  const ta = modal.getByRole('textbox', { name: '平台模型 JSON' })
  await ta.fill('{bad')
  await modal.getByRole('button', { name: '提交 adopt' }).click()
  await expect(modal.locator('.note.warn')).toContainText('JSON 解析失败')
  await ta.fill(JSON.stringify({ model_id: 'wm-basic@2', provenance: { source_id: 'wm', source_revision: 2 } }))
  await modal.getByRole('button', { name: '提交 adopt' }).click()
  await expect(modal.locator('.note.warn')).toContainText('409 platform_managed')
  await ta.fill(JSON.stringify({ model_id: 'nope@1', provenance: { source_id: 'nope', source_revision: 1 } }))
  await modal.getByRole('button', { name: '提交 adopt' }).click()
  await expect(modal.locator('.note.warn')).toContainText('404')
  const payload = { model_id: 'local_meter@1', provenance: { source_id: 'local_meter', source_revision: 1, content_hash: 'abc' }, name: '本地表' }
  await ta.fill(JSON.stringify(payload))
  await modal.getByRole('button', { name: '提交 adopt' }).click()
  await expect.poll(() => adoptBodies.length).toBe(1)
  expect(adoptBodies[0]).toEqual(payload)
  await expect(modal).toBeHidden()
  await expect(page.locator('.toast.show')).toContainText('已接入平台模型 local_meter@1')

  // 退役：被引用 → 阻断说明（不发请求）
  await page.locator('tbody tr', { hasText: 'wm-basic@2' }).getByRole('button', { name: '退役' }).click()
  const blocked = page.getByRole('dialog', { name: /无法退役 wm-basic@2/ })
  await expect(blocked).toContainText('409')
  await expect(blocked).toContainText('dev_wm1')
  await blocked.getByRole('button', { name: '知道了' }).click()
  expect(retired).toHaveLength(0)
  // 退役：无引用 → 确认 → POST /sync/retire
  await page.locator('tbody tr', { hasText: 'free_m@1' }).getByRole('button', { name: '退役' }).click()
  const retireModal = page.getByRole('dialog', { name: /退役平台托管模型 · free_m@1/ })
  await expect(retireModal).toContainText('与「解除托管（detach）」不同')
  await retireModal.getByRole('button', { name: '退役', exact: true }).click()
  await expect.poll(() => retired).toEqual(['free_m@1'])
  await expect(page.locator('.toast.show')).toContainText('已退役平台托管模型 free_m@1')
})

// ── F devreg/batch ──
test('AUV2-F 设备注册批量登记：行内校验（重复/非法）+ 原子提交载荷', async ({ page }) => {
  let batches: { devices?: unknown[] }[] = []
  await page.route('**/api/v1/devreg/batch', async (r) => {
    batches.push(r.request().postDataJSON())
    await r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ status: 'ok', count: 2, devids: ['dev_wm9', 'dev_em9'] }) })
  })
  await page.goto('/models')
  await page.getByRole('tab', { name: /设备注册/ }).click()
  await page.getByRole('button', { name: '批量登记' }).click()
  const modal = page.getByRole('dialog', { name: '批量登记设备' })
  await modal.getByLabel('设备 ID 1').fill('dev_wm9')
  await modal.getByLabel('模型 1').selectOption('local_meter@1')
  await modal.getByLabel('实例化参数 1').fill('hbase=900, io=0')
  await modal.getByRole('button', { name: '添加一行' }).click()
  await modal.getByLabel('设备 ID 2').fill('dev_wm9')
  await modal.getByRole('button', { name: '批量登记（原子）' }).click()
  await expect(modal.locator('.note.warn')).toContainText('devid 重复')
  expect(batches).toHaveLength(0)
  await modal.getByLabel('设备 ID 2').fill('dev_em9')
  await modal.getByLabel('模型 2').selectOption('wm-basic@2')
  await modal.getByRole('button', { name: '批量登记（原子）' }).click()
  await expect.poll(() => batches.length).toBe(1)
  expect(batches[0].devices).toEqual([
    { devid: 'dev_wm9', model: 'local_meter@1', params: { hbase: '900', io: '0' }, overrides: {}, desc: null },
    { devid: 'dev_em9', model: 'wm-basic@2', params: {}, overrides: {}, desc: null },
  ])
  await expect(modal).toBeHidden()
  await expect(page.locator('.toast.show')).toContainText('count=2 · devids=[dev_wm9,dev_em9]')
})

// ── C/D 脚本：stdlib + 包导入/移除 ──
async function scriptsMocks(page: Page, opts: { stdlibCap?: boolean } = {}) {
  const routes: [string, unknown][] = [
    ['**/api/v1/plugins', { sources: [], sinks: [], schema_version: 1, schemas: [], capabilities: { lua_stdlib_sync: opts.stdlibCap !== false } }],
    ['**/api/v1/lua/scripts*', { scripts: [{ name: 'cx_power', role: 'transform', version_count: 2, latest_ts: 1700000100, referenced_by: ['cx_power'], managed: false }] }],
    ['**/api/v1/lua/packages', { packages: [
      { install_name: 'hub_meter', id: 'viccom/meter', version: '1.2.0', channel: 'stable', kind: 'script', roles: ['collector'], source: 'hub', trust: 'signed', modified: false, referenced_by: ['mb1'] },
      { install_name: 'local_pkg', id: 'viccom/local', version: '1.0.0', channel: 'stable', kind: 'script', roles: ['transform'], source: 'import', trust: 'unsigned_import', modified: false, referenced_by: [] },
    ] }],
    ['**/api/v1/lua/stdlib', { version: null, files: [
      { name: 'algo.crc16', path: 'algo/crc16.lua', ver: null, source: 'seed' },
      { name: 'json', path: 'json.lua', ver: '1.2.0', source: 'synced' },
    ] }],
    ['**/api/v1/inst/roster', roster],
  ]
  for (const [pattern, body] of routes) {
    await page.route(pattern, (r) => r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(body) }))
  }
}

test('AUV2-C 标准库 stdlib：文件来源列表 + 同步（pin 锁定 {} / auto）', async ({ page }) => {
  await scriptsMocks(page)
  const syncBodies: Record<string, unknown>[] = []
  await page.route('**/api/v1/lua/stdlib/sync', async (r) => {
    syncBodies.push(r.request().postDataJSON())
    await r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({
      status: 'ok', report: { added: 0, updated: 2, removed: 0, version: '1.4.1' },
      reloaded: [{ inst_id: 'cx_power', result: 'ok' }],
    }) })
  })
  await page.goto('/scripts')
  await page.getByRole('tab', { name: /标准库 stdlib/ }).click()
  await expect(page.locator('.source-bar')).toContainText('Lua 标准库')
  await expect(page.locator('.source-bar')).toContainText('seed 内置')
  await expect(page.locator('tbody tr')).toHaveCount(2)
  await expect(page.locator('tbody')).toContainText('algo.crc16')
  await expect(page.locator('tbody tr', { hasText: 'json.lua' })).toContainText('synced')
  await page.getByRole('button', { name: '同步标准库' }).click()
  await expect.poll(() => syncBodies.length).toBe(1)
  expect(syncBodies[0]).toEqual({})
  await expect(page.locator('.note').filter({ hasText: '同步完成' })).toContainText('updated 2')
  await expect(page.locator('.note').filter({ hasText: '同步完成' })).toContainText('cx_power(ok)')
  await page.getByLabel('同步 pin').selectOption('auto')
  await page.getByRole('button', { name: '同步标准库' }).click()
  await expect.poll(() => syncBodies.length).toBe(2)
  expect(syncBodies[1]).toEqual({ pin: 'auto' })
})

test('AUV2-C 标准库：能力位 lua_stdlib_sync=false → 同步禁用并给原因', async ({ page }) => {
  await scriptsMocks(page, { stdlibCap: false })
  await page.goto('/scripts')
  await page.getByRole('tab', { name: /标准库 stdlib/ }).click()
  await expect(page.getByRole('button', { name: '同步标准库' })).toBeDisabled()
  await expect(page.locator('.note.warn')).toContainText('lua_stdlib_sync')
})

test('AUV2-D 本地包导入（.luapkg 上传头/query/结果）与移除（被引用阻断 / 确认后 POST remove）', async ({ page }) => {
  await scriptsMocks(page)
  const imports: { ct?: string; url: string }[] = []
  await page.route('**/api/v1/lua/packages/import*', async (r) => {
    imports.push({ ct: r.request().headers()['content-type'], url: r.request().url() })
    await r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({
      trust: 'unsigned_import', installed: [{ id: 'viccom/local-import', version: '1.0.0' }], warnings: ['w1'], reloaded: [],
    }) })
  })
  const removed: string[] = []
  await page.route('**/api/v1/lua/packages/local_pkg/remove', async (r) => {
    removed.push(String(r.request().postDataJSON().purge_cache))
    await r.fulfill({ status: 200, contentType: 'application/json', body: '{"status":"ok"}' })
  })
  await page.goto('/scripts')
  await page.getByRole('tab', { name: /已安装托管包/ }).click()
  await page.getByRole('button', { name: '导入本地包' }).click()
  const imp = page.getByRole('dialog', { name: '导入本地包' })
  await imp.getByRole('button', { name: '导入并验签' }).click()
  await expect(imp.locator('.note.warn')).toContainText('请先选择')
  await imp.locator('#pkg-file').setInputFiles({ name: 'demo.luapkg', mimeType: 'application/octet-stream', buffer: Buffer.from('PK') })
  await expect(imp).toContainText('demo.luapkg')
  await imp.getByLabel('bundle 子集（可选）').fill('viccom/meter@1.2.0')
  await imp.locator('#pkg-overwrite').check()
  await imp.getByRole('button', { name: '导入并验签' }).click()
  await expect.poll(() => imports.length).toBe(1)
  expect(imports[0].ct).toContain('application/vnd.iot.luapkg')
  expect(imports[0].url).toContain('packages=viccom%2Fmeter%401.2.0')
  expect(imports[0].url).toContain('overwrite_modified=true')
  await expect(imp.locator('.note').filter({ hasText: '导入完成' })).toContainText('trust=unsigned_import')
  await expect(imp.locator('.note').filter({ hasText: '导入完成' })).toContainText('w1')
  await imp.getByRole('button', { name: '取消' }).click()

  // 被引用包 → 阻断说明
  await page.locator('tbody tr', { hasText: 'hub_meter' }).getByRole('button', { name: '移除' }).click()
  const blocked = page.getByRole('dialog', { name: /无法移除 hub_meter/ })
  await expect(blocked).toContainText('mb1')
  await blocked.getByRole('button', { name: '知道了' }).click()
  expect(removed).toHaveLength(0)
  // 无引用 → 确认 → POST remove {purge_cache:false}
  await page.locator('tbody tr', { hasText: 'local_pkg' }).getByRole('button', { name: '移除' }).click()
  const confirm = page.getByRole('dialog', { name: /移除托管包 · local_pkg/ })
  await confirm.getByRole('button', { name: '移除', exact: true }).click()
  await expect.poll(() => removed).toEqual(['false'])
  await expect(page.locator('.toast.show')).toContainText('已移除 local_pkg')
})

// ── J checktoken 启动会话校验 ──
test('AUV2-J checktoken：启动校验 401 → 清会话并回登录页（带 redirect）', async ({ page }) => {
  await page.unroute('**/api/v1/user/checktoken')
  await page.route('**/api/v1/user/checktoken', (r) => r.fulfill({ status: 401, contentType: 'application/json', body: '{"error":"unauthorized"}' }))
  await page.goto('/overview')
  await expect(page).toHaveURL(/\/login\?redirect=/)
  const token = await page.evaluate(() => localStorage.getItem('webhmi_token'))
  expect(token).toBeNull()
})
