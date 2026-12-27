// frontend-v2/e2e/instances.spec.ts
// T6：角色/协议族/状态/搜索过滤、外部实例一次性 token、删除级联确认、详情日志。
import { expect, test, type Page } from '@playwright/test'

const roster = [
  // trace_capable 由后端 roster 派生（SourceEntry.trace）：前端不再维护 app_code 白名单
  { inst_id: 'mb_gateway', app_code: 'modbusClient', app_type: 'south', state: 'running', trace_capable: true, app_config: { endpoint: '10.0.0.5:502', period: 2 }, devices: [{ devid: 'dev_wm1', bind: { slave_id: '1' } }] },
  { inst_id: 'ua_meters', app_code: 'opcuaClient', app_type: 'south', state: 'running', trace_capable: false, app_config: { endpoint: 'opc.tcp://10.0.0.9:4840', period: 2 }, devices: [] },
  { inst_id: 's7_line1', app_code: 's7Client', app_type: 'south', state: 'stopped', trace_capable: false, app_config: { endpoint: '10.0.0.7:102' }, devices: [] },
  { inst_id: 'cx_power', app_code: 'luaTransform', app_type: 'south', state: 'running', trace_capable: false, app_config: { period: 1 }, devices: [] },
  { inst_id: 'mqtt_out', app_code: 'luaNorth', app_type: 'north', state: 'running', trace_capable: false, app_config: { broker: 'tcp://10.0.0.3:1883' }, devices: [] },
  { inst_id: 'ext1', app_code: 'sidecarClient', app_type: 'south', host_kind: 'external', state: 'stopped', trace_capable: false, app_config: {}, devices: [] },
]

async function mockAll(page: Page) {
  const bodies: [string, unknown][] = [
    ['**/api/v1/inst/roster', roster],
    ['**/api/v1/plugins', { sources: ['modbusClient', 'opcuaClient', 's7Client', 'sidecarClient', 'luaTransform'], sinks: ['luaNorth'], schema_version: 1, schemas: [{ app_code: 'modbusClient', fields: [{ key: 'endpoint', label: 'TCP 端点', type: 'string' }, { key: 'period', label: '采集周期(秒)', type: 'number', default: 2 }] }] }],
    ['**/api/v1/devmodels', { m1: { model_id: 'wm-basic@1', vendor: 'viccom', params: ['hbase'], param_specs: { hbase: { default: '0' } }, tags: [] } }],
    ['**/api/v1/devreg', { dev_wm1: { devid: 'dev_wm1', model: 'wm-basic@1', params: { hbase: '0' }, overrides: {}, desc: null } }],
    ['**/api/v1/logs/recent*', [{ ts: '2026-12-26T03:00:00Z', level: 'INFO', message: 'tick ok', fields: { inst_id: 'mb_gateway' } }]],
    ['**/api/v1/inst/stats*', { inst_id: 'mb_gateway', app_code: 'modbusClient', host_kind: 'builtin', state: 'running', health: { status: 'running', tick_count: 184223, fail_count: 0, last_activity_ts: 1700000000, last_activity_duration_ms: 12, last_err: null, extra: { reconnect_count: 1 } } }],
    ['**/api/v1/inst/trace*', { status: 'ok', deadline_ms: 60000 }],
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
    // FakeES：实例页 state 帧 / 详情日志 log 帧 / 报文 packet 帧由测试手动注入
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

test('@T6 角色 Tab 计数 + 协议族/状态/搜索过滤', async ({ page }) => {
  await page.goto('/instances')
  const tabs = page.getByRole('tab')
  await expect(tabs.nth(0)).toContainText('采集')
  await expect(tabs.nth(0).locator('.tag')).toHaveText('3')
  await expect(tabs.nth(1).locator('.tag')).toHaveText('1')
  await expect(tabs.nth(3).locator('.tag')).toHaveText('1')

  // 采集 Tab 默认：3 条
  await expect(page.locator('tbody tr')).toHaveCount(3)
  await expect(page.locator('.toolbar .cell-sub', { hasText: '显示' })).toHaveText('显示 3 个实例')
  // FIX3：协议族 chips 带计数（全部 3 / Modbus 1 / OPC UA 1 / 西门子 1）
  await expect(page.getByRole('button', { name: '全部 3' })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Modbus 1' })).toBeVisible()
  await expect(page.getByRole('button', { name: 'OPC UA 1' })).toBeVisible()

  // 协议族：西门子 → 只剩 s7_line1
  await page.getByRole('button', { name: '西门子' }).click()
  await expect(page.locator('tbody tr')).toHaveCount(1)
  await expect(page.locator('tbody')).toContainText('s7_line1')

  // 状态：已停止（在西门子族内仍 1）
  await page.getByRole('button', { name: '已停止' }).click()
  await expect(page.locator('tbody tr')).toHaveCount(1)

  // 搜索：清家族（全部 N）+ 清状态（全部）后按 opc.tcp
  await page.getByRole('button', { name: /^全部 \d+$/ }).first().click()
  await page.getByRole('button', { name: '全部', exact: true }).click()
  await page.getByLabel('搜索实例').fill('opc.tcp')
  await expect(page.locator('tbody tr')).toHaveCount(1)
  await expect(page.locator('tbody')).toContainText('ua_meters')
})

test('@T6 新建外部实例：保存后 token 只显示一次', async ({ page }) => {
  await page.goto('/instances')
  await page.getByRole('button', { name: '新建实例' }).click()
  await expect(page.getByRole('dialog', { name: '新建实例' })).toBeVisible()
  await page.getByLabel('实例 ID').fill('ext_new')
  await page.getByLabel('角色', { exact: true }).selectOption('external')
  // FIX3：外部角色 → 插件为自由文本（外部插件名）
  await page.getByLabel('插件名（外部）').fill('sidecarClient')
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
  await expect(drawer.locator('.stream')).toContainText('tick ok')
})

test('@FIX2 实例 SSE state 帧：行状态徽标与角色计数随之更新', async ({ page }) => {
  await page.goto('/instances')
  await expect(page.locator('tbody tr', { hasText: 'mb_gateway' })).toContainText('运行中')
  await page.evaluate(() => {
    const es = (window as unknown as { __es: { listeners: Record<string, (e: MessageEvent) => void> } }).__es
    es.listeners.state({ data: JSON.stringify({ kind: 'state', inst_id: 'mb_gateway', state: 'stopped', app_code: 'modbusClient', host_kind: 'builtin', ts: '2026-12-26T03:10:00Z' }) } as MessageEvent)
  })
  await expect(page.locator('tbody tr', { hasText: 'mb_gateway' })).toContainText('已停止')
})

test('@FIX2 实例详情概览：/inst/stats 健康指标 + 底部重载实例', async ({ page }) => {
  const reloads: string[] = []
  await page.route('**/api/v1/lua/reload*', async (r) => {
    reloads.push(r.request().url())
    await r.fulfill({ status: 200, contentType: 'application/json', body: '{"status":"ok"}' })
  })
  await page.goto('/instances')
  await page.locator('tbody tr', { hasText: 'mb_gateway' }).getByRole('button', { name: '详情' }).click()
  const drawer = page.getByRole('dialog', { name: /实例详情/ })
  await expect(drawer.locator('.stat-list').first()).toContainText('modbusClient')
  await expect(drawer).toContainText('运行 tick')
  await expect(drawer).toContainText('184,223')
  await expect(drawer).toContainText('extra.reconnect_count')
  await drawer.getByRole('button', { name: '重载实例' }).click()
  await expect(page.locator('.toast.show')).toContainText('已重载实例 mb_gateway')
  await expect.poll(() => reloads.length).toBe(1)
})

test('@FIX2 实例详情运行日志：订阅追加 SSE log 帧 + 级别/关键字过滤', async ({ page }) => {
  await page.goto('/instances')
  await page.locator('tbody tr', { hasText: 'mb_gateway' }).getByRole('button', { name: '详情' }).click()
  const drawer = page.getByRole('dialog', { name: /实例详情/ })
  await drawer.getByRole('tab', { name: '运行日志' }).click()
  await expect(drawer.locator('.stream')).toContainText('tick ok')
  await drawer.getByRole('button', { name: '订阅', exact: true }).click()
  await page.evaluate(() => {
    const es = (window as unknown as { __es: { listeners: Record<string, (e: MessageEvent) => void> } }).__es
    es.listeners.log({ data: JSON.stringify({ ts: '2026-12-26T03:00:05Z', level: 'WARN', target: 'rs_iot::modbus', message: 'live inst log', fields: { inst_id: 'mb_gateway' } }) } as MessageEvent)
    es.listeners.log({ data: JSON.stringify({ ts: '2026-12-26T03:00:06Z', level: 'ERROR', target: 'rs_iot::modbus', message: 'other inst log', fields: { inst_id: 'other' } }) } as MessageEvent)
  })
  await expect(drawer.locator('.stream')).toContainText('live inst log')
  await expect(drawer.locator('.stream')).not.toContainText('other inst log')
  await drawer.getByRole('button', { name: 'WARN' }).click()
  await expect(drawer.locator('.stream')).not.toContainText('tick ok')
  await expect(drawer.locator('.stream')).toContainText('live inst log')
  await drawer.getByLabel('搜索日志').fill('nomatch')
  await expect(drawer.locator('.muted-box')).toContainText('无匹配日志')
})

test('@FIX2+AUV2-H 实例详情通讯报文：trace 开关（POST/GET/DELETE）、长度/ASCII 列、方向与关键字过滤、SSE packet 追加', async ({ page }) => {
  let traceActive: string[] = []
  const traceCalls: string[] = []
  await page.route('**/api/v1/inst/trace*', async (r) => {
    const req = r.request()
    if (req.method() === 'POST') {
      const body = req.postDataJSON()
      traceCalls.push('POST ' + body.inst_id + ' ' + body.duration_secs)
      traceActive = [body.inst_id]
      return r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ status: 'ok', deadline_ms: Date.now() + 60000 }) })
    }
    if (req.method() === 'DELETE') {
      const id = new URL(req.url()).searchParams.get('inst_id')
      traceCalls.push('DELETE ' + id)
      traceActive = traceActive.filter((x) => x !== id)
      return r.fulfill({ status: 200, contentType: 'application/json', body: '{"status":"ok"}' })
    }
    traceCalls.push('GET')
    return r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ active: traceActive }) })
  })
  await page.route('**/api/v1/logs/recent*', (r) => {
    const url = r.request().url()
    if (url.includes('target=io_trace')) {
      return r.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify([{ ts: '2026-12-26T03:00:00Z', level: 'TRACE', target: 'io_trace', message: '', fields: { inst_id: 'mb_gateway', dir: 'Tx', hex: '01 03 00 41' } }]),
      })
    }
    return r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify([{ ts: '2026-12-26T03:00:00Z', level: 'INFO', message: 'tick ok', fields: { inst_id: 'mb_gateway' } }]) })
  })
  await page.goto('/instances')
  await page.locator('tbody tr', { hasText: 'mb_gateway' }).getByRole('button', { name: '详情' }).click()
  const drawer = page.getByRole('dialog', { name: /实例详情/ })
  await drawer.getByRole('tab', { name: '通讯报文' }).click()
  await expect(drawer.getByText('未激活')).toBeVisible()
  await drawer.getByRole('button', { name: '激活 trace 60s' }).click()
  await expect.poll(() => traceCalls).toContain('POST mb_gateway 60')
  await expect(drawer.getByText(/已激活/)).toBeVisible()
  await expect(drawer.getByRole('button', { name: '提前关闭' })).toBeVisible()
  await expect(drawer.locator('tbody tr').first()).toContainText('TX')
  await expect(drawer.locator('tbody tr').first()).toContainText('4 B')
  await expect(drawer.locator('tbody tr').first()).toContainText('01 03 00 41')
  await expect(drawer.locator('tbody tr').first()).toContainText('A')
  await page.evaluate(() => {
    const es = (window as unknown as { __es: { listeners: Record<string, (e: MessageEvent) => void> } }).__es
    es.listeners.packet({ data: JSON.stringify({ kind: 'packet', inst_id: 'mb_gateway', dir: 'rx', hex: '0A 7B', ts: '2026-12-26T03:00:01Z' }) } as MessageEvent)
  })
  await expect(drawer.locator('tbody')).toContainText('0A 7B')
  await drawer.getByRole('button', { name: 'RX 收' }).click()
  await expect(drawer.locator('tbody tr')).toHaveCount(1)
  await expect(drawer.locator('tbody')).toContainText('0A 7B')
  await drawer.getByLabel('搜索报文').fill('zzz')
  await expect(drawer.locator('tbody')).toContainText('暂无报文')
  // 提前关闭（DELETE /inst/trace?inst_id=）
  await drawer.getByRole('button', { name: '提前关闭' }).click()
  await expect.poll(() => traceCalls).toContain('DELETE mb_gateway')
  await expect(drawer.getByText('未激活')).toBeVisible()
})

test('@SEM 实例详情通讯报文（语义日志面）：库自管传输的插件显示解码后的收发语义行，复用同一 trace 开关', async ({ page }) => {
  // roster 的 trace_kind=semantic：协议库自管 socket、拿不到裸字节，激活后给语义日志
  await page.route('**/api/v1/inst/roster', (r) =>
    r.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify([
        { inst_id: 'iec_line', app_code: 'iec104Client', app_type: 'south', state: 'running', trace_capable: true, trace_kind: 'semantic', app_config: { endpoint: '10.0.0.9:2404', period: 2 }, devices: [] },
      ]),
    }))
  let active: string[] = []
  const posts: string[] = []
  await page.route('**/api/v1/inst/trace*', async (r) => {
    const req = r.request()
    if (req.method() === 'POST') {
      posts.push(req.postDataJSON().inst_id)
      active = [req.postDataJSON().inst_id]
      return r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ status: 'ok', deadline_ms: Date.now() + 60000 }) })
    }
    return r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ active }) })
  })
  await page.route('**/api/v1/logs/recent*', (r) => {
    if (!r.request().url().includes('target=proto_trace')) {
      return r.fulfill({ status: 200, contentType: 'application/json', body: '[]' })
    }
    return r.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify([
        { ts: '2026-12-27T03:00:00Z', level: 'DEBUG', target: 'proto_trace', message: 'C_IC_NA_1 cot=act ca=1 oa=0 总召', fields: { inst_id: 'iec_line', dir: 'tx' } },
        { ts: '2026-12-27T03:00:01Z', level: 'DEBUG', target: 'proto_trace', message: 'M_ME_NC_1 cot=spont ca=1 oa=0 neg=0 100=220.5', fields: { inst_id: 'iec_line', dir: 'rx' } },
      ]),
    })
  })
  await page.goto('/instances')
  await page.locator('tbody tr', { hasText: 'iec_line' }).getByRole('button', { name: '详情' }).click()
  const drawer = page.getByRole('dialog', { name: /实例详情/ })
  await drawer.getByRole('tab', { name: '通讯报文' }).click()
  await expect(drawer.locator('.badge', { hasText: '语义日志' })).toBeVisible()
  await expect(drawer.locator('thead')).toContainText('解码后的收发语义')
  await expect(drawer.locator('tbody')).toContainText('C_IC_NA_1 cot=act ca=1')
  await expect(drawer.locator('tbody')).toContainText('M_ME_NC_1 cot=spont ca=1 oa=0 neg=0 100=220.5')
  // SSE log 帧（target=proto_trace）实时追加；别的实例的行不进本页签
  await page.evaluate(() => {
    const es = (window as unknown as { __es: { listeners: Record<string, (e: MessageEvent) => void> } }).__es
    es.listeners.log({ data: JSON.stringify({ kind: 'log', ts: '2026-12-27T03:00:02Z', level: 'DEBUG', target: 'proto_trace', message: '连接已建立：STARTDT con', fields: { inst_id: 'iec_line', dir: 'evt' } }) } as MessageEvent)
    es.listeners.log({ data: JSON.stringify({ kind: 'log', ts: '2026-12-27T03:00:02Z', level: 'DEBUG', target: 'proto_trace', message: '别的实例的行', fields: { inst_id: 'other', dir: 'rx' } }) } as MessageEvent)
  })
  await expect(drawer.locator('tbody')).toContainText('连接已建立')
  await expect(drawer.locator('tbody')).not.toContainText('别的实例的行')
  // 方向过滤：RX 只剩语义收行
  await drawer.getByRole('button', { name: 'RX 收' }).click()
  await expect(drawer.locator('tbody tr')).toHaveCount(1)
  await expect(drawer.locator('tbody')).toContainText('100=220.5')
  // 激活走同一个开关（POST /inst/trace）
  await drawer.getByRole('button', { name: '激活 trace 60s' }).click()
  await expect.poll(() => posts).toContain('iec_line')
  await expect(drawer.getByText(/已激活/)).toBeVisible()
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
  // FIX3：批量生成 → 待新建行（可编辑）再保存
  await dlg.getByRole('button', { name: '批量生成' }).click()
  await expect(dlg.locator('.if-dev')).toHaveCount(2)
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

test('@FIX3 新建实例表单：插件按角色过滤 + 宿主形态 + 外部自由 app_code', async ({ page }) => {
  await page.goto('/instances')
  await page.getByRole('button', { name: '新建实例' }).click()
  const dlg = page.getByRole('dialog', { name: '新建实例' })
  const plugin = dlg.getByLabel('插件', { exact: true })
  await expect(plugin.locator('option')).toHaveText(['modbusClient · collect', 'opcuaClient · collect', 's7Client · collect'])
  await dlg.getByLabel('角色', { exact: true }).selectOption('transform')
  await expect(plugin.locator('option')).toHaveText(['luaTransform · transform'])
  await dlg.getByLabel('角色', { exact: true }).selectOption('north')
  await expect(plugin.locator('option')).toHaveText(['luaNorth · north'])
  await expect(dlg.getByLabel('宿主形态')).toHaveValue('builtin')
})

test('@FIX4 脚本页「新建测试实例」预填：?new=luaTransform&role=transform&script=cx_power', async ({ page }) => {
  await page.goto('/instances?new=luaTransform&role=transform&script=cx_power')
  const dlg = page.getByRole('dialog', { name: '新建实例' })
  await expect(dlg).toBeVisible()
  await expect(dlg.getByLabel('角色', { exact: true })).toHaveValue('transform')
  await expect(dlg.getByLabel('插件', { exact: true })).toHaveValue('luaTransform')
  await expect(dlg.getByLabel('脚本目录名')).toHaveValue('cx_power')
})

test('@AUV2-H OPC UA 实例：报文页明确无裸报文 trace（按钮禁用），日志为空给原因', async ({ page }) => {
  await page.route('**/api/v1/logs/recent*', (r) => {
    // 仅有 mb_gateway 的日志；ua_meters 空
    const url = new URL(r.request().url())
    const inst = url.searchParams.get('inst_id')
    const body = inst === 'ua_meters' ? [] : [{ ts: '2026-12-26T03:00:00Z', level: 'INFO', message: 'tick ok', fields: { inst_id: 'mb_gateway' } }]
    return r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(body) })
  })
  await page.goto('/instances')
  await page.locator('tbody tr', { hasText: 'ua_meters' }).getByRole('button', { name: '详情' }).click()
  const drawer = page.getByRole('dialog', { name: /实例详情/ })
  await drawer.getByRole('tab', { name: '通讯报文' }).click()
  await expect(drawer.locator('.badge', { hasText: '无裸报文' })).toBeVisible()
  await expect(drawer.getByRole('button', { name: '激活 trace 60s' })).toBeDisabled()
  await expect(drawer.locator('.muted-box')).toContainText('未接入裸报文 trace')
  await drawer.getByRole('tab', { name: '运行日志' }).click()
  await expect(drawer.locator('.muted-box')).toContainText('该实例暂无日志')
})
