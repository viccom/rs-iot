// frontend-v2/src/components/domain/instances/InstanceFormDrawer.test.ts
// FIX1/A1 红→绿起点：string[]（subscribe）逗号输入 → 提交拆数组；编辑态数组回显；number 清空删键。
import { describe, expect, it } from 'vitest'
import { mountWithPinia } from '../../../test/mount'
import InstanceFormDrawer from './InstanceFormDrawer.vue'
import type { RosterEntry } from '../../../api/overview'

type Payload = { instId: string; config: { app_config: Record<string, unknown> }; newDevices: unknown[]; reload: boolean }

function mountForm(mode: 'create' | 'edit', entry: RosterEntry | null) {
  return mountWithPinia(InstanceFormDrawer, {
    props: { open: true, mode, entry, sources: ['luaTransform', 'modbusClient'], sinks: [], remoteSchemas: null, models: {}, devreg: {} },
  })
}

async function submit(w: ReturnType<typeof mountForm>): Promise<Payload> {
  const btn = w.findAll('button').find((b) => b.text() === '保存' || b.text() === '保存并重载')
  expect(btn, '保存按钮存在（新建=保存，编辑=保存并重载）').toBeTruthy()
  await btn!.trigger('click')
  const ev = w.emitted('submit')
  expect(ev, 'emit submit').toBeTruthy()
  return ev![0][0] as Payload
}

describe('FIX1/A1 InstanceFormDrawer：字段类型 → app_config 值映射', () => {
  it('新建：subscribe（string[]）逗号输入，提交拆成字符串数组', async () => {
    const w = mountForm('create', null)
    await w.find('#if-id').setValue('cx_test')
    // FIX3：插件下拉按角色过滤——切到「加工」后默认插件才落到 luaTransform
    await w.find('#if-role').setValue('transform')
    const sub = w.find('#if-subscribe')
    expect(sub.exists()).toBe(true)
    expect((sub.element as HTMLInputElement).value).toBe('')
    await sub.setValue('dev1, dev2.*,,')
    const p = await submit(w)
    expect(p.config.app_config.subscribe).toEqual(['dev1', 'dev2.*'])
  })

  it('编辑：后端回来的数组回显为逗号文本；改成单个后再提交仍是数组', async () => {
    const entry: RosterEntry = {
      inst_id: 'cx_power',
      app_code: 'luaTransform',
      app_type: 'south',
      state: 'running',
      auto_start: true,
      app_config: { script: 'agg', period: 5, subscribe: ['dev_em1', 'dev_em2'] },
      devices: [],
    }
    const w = mountForm('edit', entry)
    const sub = w.find('#if-subscribe')
    expect((sub.element as HTMLInputElement).value).toBe('dev_em1,dev_em2')
    await sub.setValue('dev_em3')
    const p = await submit(w)
    expect(p.config.app_config.subscribe).toEqual(['dev_em3'])
    expect(p.config.app_config.period).toBe(5)
    expect(p.reload).toBe(true)
  })

  it('number 字段清空 → 提交时删除该键（不留空串给后端 parse）', async () => {
    const w = mountForm('create', null)
    await w.find('#if-id').setValue('cx_test')
    await w.find('#if-role').setValue('transform')
    await w.find('#if-period').setValue('')
    const p = await submit(w)
    expect('period' in p.config.app_config).toBe(false)
    expect(p.config.app_config.callback_timeout_ms).toBe(10000)
  })
})

describe('FIX3 InstanceFormDrawer：角色过滤插件 / 宿主形态 / 外部自由 app_code / 按模型新建', () => {
  function mountWithModels() {
    return mountWithPinia(InstanceFormDrawer, {
      props: {
        open: true,
        mode: 'create' as const,
        entry: null,
        sources: ['modbusClient', 'opcuaClient', 'luaTransform', 'selfMonitor'],
        sinks: ['luaNorth'],
        remoteSchemas: null,
        models: { 'wm-basic@1': { model_id: 'wm-basic@1', name: '水表', vendor: null, model_no: null, category: null, desc: null, params: ['hbase', 'io'], param_specs: { hbase: { default: '0', desc: '寄存器起始' }, io: { default: '0', desc: 'IOA 起始' } }, tags: [], provenance: null } },
        devreg: {},
      },
    })
  }

  it('插件选项按角色过滤：采集只有采集插件；切北向 → luaNorth；外部 → 自由输入 app_code', async () => {
    const w = mountWithModels()
    const plugin = w.find('#if-plugin')
    expect(plugin.findAll('option').map((o) => o.text())).toEqual(['modbusClient · collect', 'opcuaClient · collect'])
    await w.find('#if-role').setValue('north')
    expect(w.find('#if-plugin').findAll('option').map((o) => o.text())).toEqual(['luaNorth · north'])
    await w.find('#if-role').setValue('external')
    // 外部角色：插件变成自由文本输入 + 提交带 host_kind=external
    expect(w.find('#if-plugin').element.tagName).toBe('INPUT')
    await w.find('#if-id').setValue('ext_new')
    await w.find('#if-plugin').setValue('pythonBridge')
    const btn = w.findAll('button').find((b) => b.text() === '保存')!
    await btn.trigger('click')
    const p = w.emitted('submit')![0][0] as { config: { app_code: string; host_kind?: string } }
    expect(p.config.app_code).toBe('pythonBridge')
    expect(p.config.host_kind).toBe('external')
  })

  it('按模型新建：批量生成 2 台 + 单台 → 可编辑行；提交 devices.bind 带默认值、newDevices 带 model/params', async () => {
    const w = mountWithModels()
    await w.find('#if-id').setValue('mb_fix')
    await w.find('#if-role').setValue('collect')
    // Segmented 切换为「按模型新建并绑定」
    const seg = w.findAll('button').find((b) => b.text() === '按模型新建并绑定')!
    await seg.trigger('click')
    await w.find('#if-count').setValue('2')
    await w.find('#if-pattern').setValue('dev_{n}')
    await w.findAll('button').find((b) => b.text() === '批量生成')!.trigger('click')
    await w.findAll('button').find((b) => b.text() === '单台')!.trigger('click')
    expect(w.findAll('.if-dev')).toHaveLength(3)
    // 可编辑行：改第一台设备 ID 与参数
    await w.find('[aria-label="新建设备 ID 1"]').setValue('dev_a')
    await w.find('[aria-label="新设备 1 参数 hbase"]').setValue('200')
    const btn = w.findAll('button').find((b) => b.text() === '保存')!
    await btn.trigger('click')
    const p = w.emitted('submit')![0][0] as {
      config: { devices: { devid: string; bind: Record<string, string> }[] }
      newDevices: { devid: string; model: string; params: Record<string, string> }[]
    }
    expect(p.newDevices.map((d) => d.devid)).toEqual(['dev_a', 'dev_2', 'dev_new3'])
    expect(p.newDevices[0].model).toBe('wm-basic@1')
    expect(p.newDevices[0].params.hbase).toBe('200')
    expect(p.newDevices[1].params.hbase).toBe('100')
    expect(p.config.devices[0].bind).toEqual({ slave_id: '1', collect_group: 'group1', interval_ms: '3000' })
  })

  it('重复 devid 校验：已有绑定 + 新建设备重复时阻止提交', async () => {
    const w = mountWithModels()
    await w.find('#if-id').setValue('mb_fix')
    await w.find('#if-role').setValue('collect')
    await w.findAll('button').find((b) => b.text() === '按模型新建并绑定')!.trigger('click')
    await w.findAll('button').find((b) => b.text() === '单台')!.trigger('click')
    await w.findAll('button').find((b) => b.text() === '单台')!.trigger('click')
    await w.find('[aria-label="新建设备 ID 2"]').setValue('dev_new1')
    await w.findAll('button').find((b) => b.text() === '保存')!.trigger('click')
    expect(w.emitted('submit')).toBeUndefined()
    expect(w.find('.note.warn').text()).toContain('重复绑定设备')
  })
})
