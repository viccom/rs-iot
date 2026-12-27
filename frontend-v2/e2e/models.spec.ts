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
    ['**/api/v1/inst/roster', [{ inst_id: 'mb_gateway', app_code: 'modbusClient', app_type: 'south', state: 'running', devices: [{ devid: 'dev_wm1' }] }]],
    ['**/api/v1/rtdata/summary', { staleness_secs: 30, devices: [{ devid: 'dev_wm1', points: 1, last_ts: 1700000000, online: true, values: {} }] }],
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
  // RV-01：后端 CloneReq{source_model_id,new_model_id}
  let cloned = ''
  let cloneBody: Record<string, unknown> = {}
  await page.route('**/api/v1/devmodel/clone', async (r) => {
    cloneBody = r.request().postDataJSON()
    cloned = String(cloneBody.new_model_id ?? '')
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
  // FIX4：复刻弹窗（新 ID + 可选 retarget 引用设备）
  await managedRow.getByRole('button', { name: '复刻' }).click()
  const cloneModal = page.getByRole('dialog', { name: /复刻为本地模型/ })
  await expect(cloneModal).toBeVisible()
  await expect(cloneModal.getByLabel('新模型 ID')).toHaveValue('wm-basic@2-local')
  await expect(cloneModal).toContainText('同时把引用该模型的 1 台设备切到本地副本')
  await cloneModal.getByRole('button', { name: '确认复刻' }).click()
  await expect.poll(() => cloned).toBe('wm-basic@2-local')
  expect(cloneBody).toEqual({ source_model_id: 'wm-basic@2', new_model_id: 'wm-basic@2-local' })
  await expect(page.locator('.toast.show')).toContainText('已复刻为 wm-basic@2-local')
  // FIX4：解除托管二次确认（危险动作）
  await managedRow.getByRole('button', { name: '解除托管' }).click()
  const detachModal = page.getByRole('dialog', { name: /解除托管（原地）/ })
  await expect(detachModal).toBeVisible()
  await expect(detachModal.locator('.note.warn')).toContainText('这是高级动作')
  await detachModal.getByRole('button', { name: '取消' }).click()
  await expect(detachModal).toBeHidden()
  await managedRow.getByRole('button', { name: '解除托管' }).click()
  await detachModal.getByRole('button', { name: '确认解除托管' }).click()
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
  await drawer.getByLabel('品类').selectOption('water-meter')
  await drawer.getByLabel('协议').selectOption('Modbus TCP')
  // FIX4：实例化参数（名+说明+默认值 → params + param_specs）
  await drawer.getByRole('button', { name: '添加参数' }).click()
  await drawer.getByLabel('参数 1 名称').fill('hbase')
  await drawer.getByLabel('参数 1 说明').fill('寄存器起始')
  await drawer.getByLabel('参数 1 默认值').fill('0')
  await drawer.getByLabel('tag 1 名称').fill('flow')
  await drawer.getByLabel('tag 1 地址').fill('holding:{hbase}:f32:ABCD')
  await drawer.getByLabel('tag 1 描述').fill('瞬时流量')
  // RV-18/38：死区输入后清空 → 提交归一为 null（而不是 ''）
  await drawer.getByLabel('tag 1 死区').fill('1.5')
  await drawer.getByLabel('tag 1 死区').fill('')
  await drawer.getByRole('button', { name: '添加标签' }).click()
  await drawer.getByRole('button', { name: '添加标签' }).count()
  await drawer.getByRole('button', { name: '创建本地模型' }).click()
  await expect.poll(() => sent.model_id).toBe('my_meter@1')
  expect((sent.tags as unknown[]).length).toBeGreaterThanOrEqual(1)
  expect(sent.category).toBe('water-meter')
  expect(sent.protocol).toBe('Modbus TCP')
  expect(sent.param_specs).toMatchObject({ hbase: { desc: '寄存器起始', default: '0' } })
  expect((sent.tags as { desc?: string }[])[0].desc).toBe('瞬时流量')
  expect((sent.tags as { props?: { deadband?: unknown } }[])[0].props?.deadband).toBeNull()
})

test('@FIX4 模型详情抽屉 + 复刻勾选 retarget 引用设备', async ({ page }) => {
  await page.route('**/api/v1/devmodel/clone', async (r) => {
    const body = r.request().postDataJSON()
    await r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ status: 'ok', model_id: body.new_model_id }) })
  })
  const retargets: Record<string, unknown>[] = []
  await page.route('**/api/v1/devreg/retarget', async (r) => {
    retargets.push(r.request().postDataJSON())
    await r.fulfill({ status: 200, contentType: 'application/json', body: '{"status":"ok","restart_required":true,"retargeted":1}' })
  })
  await page.goto('/models')
  await page.locator('tbody tr', { hasText: 'wm-basic@2' }).getByRole('button', { name: '查看' }).click()
  const detail = page.getByRole('dialog', { name: /水表基础/ })
  await expect(detail).toBeVisible()
  await expect(detail).toContainText('标签模板')
  await expect(detail).toContainText('flow')
  await expect(detail).toContainText('平台托管')
  await detail.getByRole('button', { name: '复刻为本地' }).click()
  const modal = page.getByRole('dialog', { name: /复刻为本地模型/ })
  await modal.getByLabel('新模型 ID').fill('wm-basic@2-copy')
  await modal.getByLabel(/同时把引用该模型的 1 台设备/).check()
  await modal.getByRole('button', { name: '确认复刻' }).click()
  await expect.poll(() => retargets.length).toBe(1)
  expect(retargets[0]).toMatchObject({ from_model: 'wm-basic@2', to_model: 'wm-basic@2-copy' })
  await expect(page.locator('.toast.show')).toContainText('1 台设备已 retarget')
})

test('@FIX4 删除本地模型需二次确认', async ({ page }) => {
  let deleted = ''
  await page.route('**/api/v1/devmodel/delete', async (r) => {
    deleted = r.request().postDataJSON().model_id
    await r.fulfill({ status: 200, contentType: 'application/json', body: '{"status":"ok"}' })
  })
  await page.goto('/models')
  await page.locator('tbody tr', { hasText: 'local_meter@1' }).getByRole('button', { name: '删除' }).click()
  const modal = page.getByRole('dialog', { name: /删除模型/ })
  await expect(modal).toBeVisible()
  await modal.getByRole('button', { name: '删除', exact: true }).click()
  await expect.poll(() => deleted).toBe('local_meter@1')
})

test('@FIX4 设备注册表：归属实例 + 最近采到列', async ({ page }) => {
  await page.goto('/models')
  await page.getByRole('tab', { name: /设备注册/ }).click()
  await expect(page.locator('thead')).toContainText('归属实例')
  await expect(page.locator('thead')).toContainText('最近采到')
  const row = page.locator('tbody tr', { hasText: 'dev_wm1' })
  await expect(row).toContainText('mb_gateway')
  await expect(row).not.toContainText('—')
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
