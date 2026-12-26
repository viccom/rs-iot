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
    await w.find('#if-period').setValue('')
    const p = await submit(w)
    expect('period' in p.config.app_config).toBe(false)
    expect(p.config.app_config.callback_timeout_ms).toBe(10000)
  })
})
