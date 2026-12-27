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
  // GET /rtdatas?dev_id= 的真实扁平形状：{"<devid>.<tag>": cell}
  'dev_wm1.flow': [1700000000, '10:00:00', 1.25],
  'dev_wm1.total': [1700000000, '10:00:00', 33],
  'dev_wm1.derived': [1700000000, '10:00:00', null, ['bad', 'BadTimeout']],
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
  await page.route('**/api/v1/history/stats*', (route) => {
    const url = new URL(route.request().url())
    const tag = url.searchParams.get('tag') || ''
    const stats = tag === 'flow'
      ? { count: 3, truncated: false, last: 3, last_ts: 1700000120, last_quality: 'bad:BadTimeout', avg: 2, min: 1, max: 3, sum: 6 }
      : { count: 3, truncated: true, last: 32, last_ts: 1700000120, last_quality: null, avg: 31, min: 30, max: 32, sum: 93 }
    return route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ dev_id: url.searchParams.get('dev_id'), tag, stats }) })
  })
  for (const [pattern, body] of routes) {
    await page.route(pattern, (route) => route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(body) }))
  }
}

test.beforeEach(async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('webhmi_token', 'e2e')
    localStorage.setItem('webhmi_user', 'admin')
    // FakeES：设备抽屉打开的 rtdata SSE 帧由测试手动注入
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
  await expect(page.locator('.card', { hasText: '结果' }).locator('table')).toContainText('⚠ BadTimeout')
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

test('@FIX2 设备抽屉 SSE rtdata 帧：当前设备点位值实时更新（不重拉）', async ({ page }) => {
  await page.goto('/data')
  await page.locator('.dev-card', { hasText: 'dev_wm1' }).click()
  const drawer = page.getByRole('dialog', { name: /设备 · dev_wm1/ })
  await expect(drawer).toBeVisible()
  await expect(drawer.locator('tbody')).toContainText('flow')
  await page.evaluate(() => {
    const es = (window as unknown as { __es: { listeners: Record<string, (e: MessageEvent) => void> } }).__es
    es.listeners.rtdata({
      data: JSON.stringify({ kind: 'rtdata', dev_ids: ['dev_wm1'], samples: [{ devid: 'dev_wm1', values: { flow: 9.99, 'dev_wm1.total': 123 }, ts: 1700000100 }], ts: '2026-12-26T03:00:00Z' }),
    } as MessageEvent)
  })
  const flowRow = drawer.locator('tbody tr', { hasText: 'flow' }).first()
  await expect(flowRow).toContainText('9.99')
  const totalRow = drawer.locator('tbody tr', { hasText: 'total' }).first()
  await expect(totalRow).toContainText('123')
})

test('@FIX2 历史页门禁：/sysstatus.history.enabled=false → 未启用标签 + 查询禁用', async ({ page }) => {
  await page.route('**/api/v1/sysstatus', (r) =>
    r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ status: 'ok', history: { feature: true, enabled: false, engine: 'disabled', series: 0 } }) }),
  )
  await page.goto('/data')
  await page.getByRole('tab', { name: '历史数据' }).click()
  await expect(page.locator('.tag', { hasText: '历史未启用' })).toBeVisible()
  await expect(page.locator('.note.warn')).toContainText('[history].enabled')
  await expect(page.getByRole('button', { name: '查询' })).toBeDisabled()
})

test('@FIX2 历史页门禁：能力位 history=false → 未编译标签 + 查询禁用', async ({ page }) => {
  await page.route('**/api/v1/plugins', (r) =>
    r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ sources: [], sinks: [], schema_version: 1, schemas: [], capabilities: { history: false } }) }),
  )
  await page.route('**/api/v1/sysstatus', (r) =>
    r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ status: 'ok', history: { feature: true, enabled: true, engine: 'ok', series: 3 } }) }),
  )
  await page.goto('/data')
  await page.getByRole('tab', { name: '历史数据' }).click()
  await expect(page.locator('.tag', { hasText: '历史存储未编译' })).toBeVisible()
  await expect(page.getByRole('button', { name: '查询' })).toBeDisabled()
})

test('@FIX3 设备卡元信息 + 归属实例筛选 + 抽屉描述/单位/派生标记', async ({ page }) => {
  // 覆盖 tags：把 dev_wm1.derived 从 effective 里去掉（不在 /tags 里的点 = 脚本派生点）
  await page.route('**/api/v1/tags*', (r) =>
    r.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({
        'dev_wm1.flow': { rw: 'rw', unit: 'm³/h' },
        'dev_wm1.total': { rw: 'r', unit: 'm³' },
        'dev_em1.power': { rw: 'r', unit: 'kW' },
      }),
    }),
  )
  await page.goto('/data')
  const card = page.locator('.dev-card', { hasText: 'dev_wm1' })
  await expect(card).toContainText('本地')
  await expect(card).toContainText('mb_gateway')
  await expect(card.locator('.dev-name')).toContainText('m1')
  // 归属实例筛选 chips：mb_gateway 2 台
  await expect(page.getByRole('button', { name: 'mb_gateway 2' })).toBeVisible()
  await page.getByRole('button', { name: 'mb_gateway 2' }).click()
  await expect(page.locator('.dev-card')).toHaveCount(2)
  await page.getByRole('button', { name: '全部设备 2' }).click()

  await card.click()
  const drawer = page.getByRole('dialog', { name: /设备 · dev_wm1/ })
  await expect(drawer.locator('thead')).toContainText('描述')
  const flowRow = drawer.locator('tbody tr', { hasText: 'flow' }).first()
  await expect(flowRow).toContainText('m³/h')
  const derivedRow = drawer.locator('tbody tr', { hasText: 'derived' }).first()
  await expect(derivedRow).toContainText('派生')
  await expect(derivedRow).toHaveClass(/rt-derived-row/)
})

test('@FIX3 历史自定义时间：手动时间触发 custom 区间并带进 /history/batch', async ({ page }) => {
  let body: { queries?: { start?: number; end?: number; dev_id?: string; tag?: string }[] } = {}
  await page.route('**/api/v1/history/batch', async (r) => {
    body = r.request().postDataJSON()
    await r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ results: [{ dev_id: 'dev_wm1', tag: 'flow', points: [{ ts: 1, value: 1 }], count: 1 }] }) })
  })
  await page.goto('/data')
  await page.getByRole('tab', { name: '历史数据' }).click()
  await page.locator('.chips .chip', { hasText: 'flow' }).click()
  // 初始 1h 预设已回填起止输入
  await expect(page.getByLabel('开始时间')).not.toHaveValue('')
  await page.getByLabel('开始时间').fill('2026-12-25T21:00')
  await page.getByLabel('结束时间').fill('2026-12-25T22:00')
  await page.getByRole('button', { name: '查询' }).click()
  await expect.poll(() => body.queries?.length).toBe(1)
  const expectStart = Math.floor(new Date(2026, 11, 25, 21, 0, 0).getTime() / 1000)
  const expectEnd = Math.floor(new Date(2026, 11, 25, 22, 0, 0).getTime() / 1000)
  expect(body.queries![0].start).toBe(expectStart)
  expect(body.queries![0].end).toBe(expectEnd)
  const resultSub = page.locator('.card', { hasText: '结果' }).locator('.card-h .sub')
  await expect(resultSub).toContainText('21:00 → 22:00')
  await expect(resultSub).toContainText('个序列')
})

test('AUV2-G 历史窗口统计：同窗口 /history/stats → count/last/质量/avg/min/max/sum/truncated', async ({ page }) => {
  let statCalls: string[] = []
  await page.route('**/api/v1/history/stats*', async (route) => {
    const url = new URL(route.request().url())
    statCalls.push(`${url.searchParams.get('dev_id')}.${url.searchParams.get('tag')}`)
    const tag = url.searchParams.get('tag') || ''
    const stats = tag === 'flow'
      ? { count: 3, truncated: false, last: 3, last_ts: 1700000120, last_quality: 'bad:BadTimeout', avg: 2, min: 1, max: 3, sum: 6 }
      : { count: 3, truncated: true, last: 32, last_ts: 1700000120, last_quality: null, avg: 31, min: 30, max: 32, sum: 93 }
    await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ dev_id: 'dev_wm1', tag, stats }) })
  })
  await page.goto('/data')
  await page.getByRole('tab', { name: '历史数据' }).click()
  await page.locator('.chips .chip', { hasText: 'flow' }).click()
  await page.locator('.chips .chip', { hasText: 'total' }).click()
  await page.getByRole('button', { name: '查询' }).click()
  const card = page.locator('.card', { hasText: '窗口统计' })
  await expect(card).toBeVisible()
  await expect.poll(() => statCalls.sort()).toEqual(['dev_wm1.flow', 'dev_wm1.total'])
  const flowRow = card.locator('tbody tr', { hasText: 'flow' })
  await expect(flowRow).toContainText('bad:BadTimeout')
  await expect(flowRow).toContainText('false')
  const totalRow = card.locator('tbody tr', { hasText: 'total' })
  await expect(totalRow).toContainText('true')
  await expect(totalRow).toContainText('93')
})

test('@T7 历史带入含派生点：已选派生变量保留在 chip 并提示无历史归档', async ({ page }) => {
  // /tags 无 derived（脚本派生点），但实时 cells 有：模拟真实环境中派生点不在生效点表
  await page.route('**/api/v1/tags*', (r) =>
    r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ 'dev_wm1.flow': { rw: 'rw', unit: 'm³/h' }, 'dev_wm1.total': { rw: 'r', unit: 'm³' } }) }),
  )
  await page.route('**/api/v1/history/batch', (r) =>
    r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ results: [
      { dev_id: 'dev_wm1', tag: 'flow', points: [{ ts: 1700000000, value: 1 }, { ts: 1700000060, value: 2 }], count: 2 },
      { dev_id: 'dev_wm1', tag: 'derived', points: [], count: 0 },
    ] }) }),
  )
  await page.goto('/data')
  await page.locator('.dev-card', { hasText: 'dev_wm1' }).click()
  const drawer = page.getByRole('dialog', { name: /设备 · dev_wm1/ })
  await drawer.getByLabel('选择 flow').check()
  await drawer.getByLabel('选择 derived').check()
  await drawer.getByRole('button', { name: '查看历史（2）' }).click()
  await expect(page.getByRole('tab', { name: '历史数据' })).toHaveAttribute('aria-selected', 'true')
  // 两个已选变量都出现在 chips（此前派生点不在 /tags，会在历史页消失）
  await expect(page.locator('.chips .chip[aria-pressed="true"]')).toHaveCount(2)
  await expect(page.locator('.chips .chip', { hasText: '派生' })).toContainText('derived')
  await page.getByRole('button', { name: '查询', exact: true }).click()
  await expect(page.locator('.note, .cell-sub').filter({ hasText: '无历史归档' }).first()).toContainText('derived')
  await expect(page.locator('.note, .cell-sub').filter({ hasText: 'history=true' }).first()).toContainText('脚本派生点')
})
