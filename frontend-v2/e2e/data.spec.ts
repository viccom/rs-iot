// frontend-v2/e2e/data.spec.ts
// T7：设备宫格/抽屉（只读禁用、质量标记、下置）/历史查询（图/表/质量）/多选带入。
import { expect, test, type Page } from '@playwright/test'

const summary = {
  staleness_secs: 30,
  devices: [
    { devid: 'dev_wm1', points: 14, last_ts: Math.floor(Date.now() / 1000) - 5, online: true, values: { flow: 1.25, total: 33 } },
    { devid: 'dev_em1', points: 20, last_ts: Math.floor(Date.now() / 1000) - 5, online: true, values: { power: 3.2, pf: 0.98 } },
  ],
}
const tags = {
  'dev_wm1.flow': { rw: 'rw', unit: 'm³/h' },
  'dev_wm1.total': { rw: 'r', unit: 'm³' },
  'dev_wm1.derived': { rw: 'r' },
  'dev_em1.power': { rw: 'r', unit: 'kW' },
}
const roster = [
  { inst_id: 'mb_gateway', app_code: 'modbusClient', app_type: 'south', state: 'running', devices: [{ devid: 'dev_wm1' }, { devid: 'dev_em1' }] },
]
const models = {
  m1: { model_id: 'm1', vendor: null, model_no: null, category: null, desc: null, params: [], tags: [
    { name: 'flow', data_type: 'f32', addr: 'holding:0:f32:ABCD', props: {} },
    { name: 'total', data_type: 'f32', addr: 'holding:4:f32:ABCD', props: {} },
  ] },
}
const devreg = { dev_wm1: { devid: 'dev_wm1', model: 'm1', params: {}, overrides: {}, desc: null } }
const cells = {
  dev_wm1: {
    flow: [1700000000, '10:00:00', 1.25],
    total: [1700000000, '10:00:00', 33],
    derived: [1700000000, '10:00:00', null, ['bad', 'BadTimeout']],
  },
}

async function mockAll(page: Page) {
  const routes: [string, unknown][] = [
    ['**/api/v1/rtdata/summary*', summary],
    ['**/api/v1/tags*', tags],
    ['**/api/v1/inst/roster', roster],
    ['**/api/v1/devmodels', models],
    ['**/api/v1/devreg', devreg],
    ['**/api/v1/alarms*', []],
    ['**/api/v1/rtdatas*', cells],
    ['**/api/v1/history/batch', { results: [
      { dev_id: 'dev_wm1', tag: 'flow', points: [{ ts: 1700000000, value: 1 }, { ts: 1700000060, value: 2 }, { ts: 1700000120, value: 3, quality: 'bad:BadTimeout' }], count: 3 },
      { dev_id: 'dev_wm1', tag: 'total', points: [{ ts: 1700000000, value: 30 }, { ts: 1700000060, value: 31 }, { ts: 1700000120, value: 32 }], count: 3 },
    ] }],
    ['**/api/v1/command/send', { status: 'ok', request_id: 'r1', acked: true }],
  ]
  for (const [pattern, body] of routes) {
    await page.route(pattern, (route) => route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(body) }))
  }
}

test.beforeEach(async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('webhmi_token', 'e2e')
    localStorage.setItem('webhmi_user', 'admin')
  })
  await mockAll(page)
})

test('@T7 设备宫格与搜索', async ({ page }) => {
  await page.goto('/data')
  await expect(page.locator('.dev-card')).toHaveCount(2)
  await expect(page.locator('.dev-card').first()).toContainText('dev_wm1')
  await expect(page.locator('.dev-card').first()).toContainText('在线')
  await page.getByLabel('搜索设备').fill('em1')
  await expect(page.locator('.dev-card')).toHaveCount(1)
})

test('@T7 抽屉：只读点禁用下置、坏质量 ⚠、可写点下置成功', async ({ page }) => {
  await page.goto('/data')
  await page.locator('.dev-card', { hasText: 'dev_wm1' }).click()
  const drawer = page.getByRole('dialog', { name: /设备 · dev_wm1/ })
  await expect(drawer).toBeVisible()

  const totalRow = drawer.locator('tr', { hasText: 'total' })
  await expect(totalRow.getByRole('button', { name: '下置' })).toBeDisabled()
  await expect(drawer.locator('tr', { hasText: 'derived' })).toContainText('⚠ BadTimeout')

  const flowRow = drawer.locator('tr', { hasText: 'flow' })
  await flowRow.getByRole('button', { name: '下置' }).click()
  await expect(drawer.locator('.rt-panel.write')).toBeVisible()
  await drawer.getByLabel('写入值').fill('2.5')
  await drawer.getByRole('button', { name: '执行' }).click()
  await expect(drawer.locator('.rt-result')).toHaveClass(/ok/)
  await expect(drawer.locator('.rt-result')).toContainText('已投递并收到回执')
})

test('@T7 单点历史 60s 面板 + 多选带入历史页', async ({ page }) => {
  await page.goto('/data')
  await page.locator('.dev-card', { hasText: 'dev_wm1' }).click()
  const drawer = page.getByRole('dialog', { name: /设备 · dev_wm1/ })
  await drawer.locator('tr', { hasText: 'flow' }).getByRole('button', { name: '历史' }).click()
  await expect(drawer.locator('.rt-panel.hist')).toBeVisible()
  await expect(drawer.locator('svg[role="img"]')).toBeVisible()

  await drawer.getByLabel('选择 flow').check()
  await drawer.getByLabel('选择 total').check()
  await drawer.getByRole('button', { name: '查看历史（2）' }).click()
  await expect(page.getByRole('tab', { name: '历史数据' })).toHaveAttribute('aria-selected', 'true')
  await expect(page.locator('.chips .chip[aria-pressed="true"]')).toHaveCount(2)
})

test('@T7 历史查询：图表/表格切换与坏质量标记', async ({ page }) => {
  await page.goto('/data')
  await page.getByRole('tab', { name: '历史数据' }).click()
  await page.locator('.chips .chip', { hasText: 'flow' }).click()
  await page.locator('.chips .chip', { hasText: 'total' }).click()
  await page.getByRole('button', { name: '查询' }).click()
  await expect(page.locator('svg[role="img"]')).toBeVisible()
  await expect(page.locator('.legend-chip')).toHaveCount(2)
  await expect(page.locator('.legend-chip', { hasText: 'flow' })).toHaveAttribute('aria-pressed', 'true')

  await page.getByRole('button', { name: '表格' }).click()
  await expect(page.locator('table')).toContainText('⚠ BadTimeout')
})

test('@FIX1/A4 历史图：单位超出 2 种的序列不绘出，图例半透明并在说明里列名', async ({ page }) => {
  await page.route('**/api/v1/tags*', (r) =>
    r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ ...tags, 'dev_wm1.temp': { rw: 'r', unit: '°C' } }) }),
  )
  await page.route('**/api/v1/history/batch', (r) =>
    r.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({ results: [
        { dev_id: 'dev_wm1', tag: 'flow', points: [{ ts: 1700000000, value: 1 }, { ts: 1700000060, value: 2 }], count: 2 },
        { dev_id: 'dev_wm1', tag: 'total', points: [{ ts: 1700000000, value: 30 }, { ts: 1700000060, value: 31 }], count: 2 },
        { dev_id: 'dev_wm1', tag: 'temp', points: [{ ts: 1700000000, value: 20 }, { ts: 1700000060, value: 21 }], count: 2 },
      ] }),
    }),
  )
  await page.goto('/data')
  await page.getByRole('tab', { name: '历史数据' }).click()
  for (const v of ['flow', 'total', 'temp']) await page.locator('.chips .chip', { hasText: v }).click()
  await page.getByRole('button', { name: '查询' }).click()
  await expect(page.locator('.legend-chip')).toHaveCount(3)
  // 三种单位（m³/h · m³ · °C）：只画前两种，temp 不进图
  await expect(page.locator('svg[role="img"] path')).toHaveCount(2)
  await expect(page.getByTestId('hist-chart-note')).toContainText('左轴 m³/h · 右轴 m³')
  await expect(page.getByTestId('hist-chart-note')).toContainText('1 个变量单位超出 2 种，未绘出：temp')
  await expect(page.locator('.legend-chip', { hasText: 'temp' })).toHaveCSS('opacity', '0.45')
  await expect(page.locator('.legend-chip', { hasText: 'flow' })).toHaveCSS('opacity', '1')
})
