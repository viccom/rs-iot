// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createApp, nextTick, type App } from 'vue'
import { createPinia, setActivePinia } from 'pinia'
import DeviceModels from './DeviceModels.vue'
import type { DeviceEntry, DeviceModel } from '../lib/devmeta'
import { useAuthStore } from '../stores/auth'

function managedModel(): DeviceModel {
  return {
    model_id: 'acme-dtz341@3',
    vendor: 'ACME',
    model_no: 'DTZ341',
    category: 'meter',
    desc: null,
    params: ['base'],
    tags: [{
      name: 'ua',
      data_type: 'f32',
      desc: null,
      unit: 'V',
      addr: 'holding:{base}:f32',
      rw: 'r',
      props: { history: true, deadband: 0.5, desc: null, unit: 'V' },
      semantic: 'meter.voltage_a',
    }],
    provenance: {
      source: 'platform',
      source_id: 'acme-dtz341',
      source_version: '1.4.0',
      source_revision: 3,
      projection: 'rs-iot-edge@3',
      synced_at: 1734835200,
      content_hash: 'sha256:' + 'a'.repeat(64),
      source_url: 'https://platform.example/models/acme-dtz341',
    },
  }
}

function localModel(): DeviceModel {
  return {
    model_id: 'local_m',
    vendor: '本地',
    model_no: null,
    category: null,
    desc: null,
    params: ['base'],
    tags: [{
      name: 'ua',
      data_type: 'f32',
      desc: null,
      unit: null,
      addr: 'holding:{base}:f32',
      rw: 'r',
      props: { history: false, deadband: null, desc: null, unit: null },
    }],
  }
}

function device(): DeviceEntry {
  return {
    devid: 'd1',
    model: 'acme-dtz341@3',
    params: { base: '100' },
    overrides: {},
    desc: null,
  }
}

async function flushUi() {
  await nextTick()
  await new Promise(resolve => setTimeout(resolve, 0))
  await nextTick()
}

describe('DeviceModels 平台只读态与批量升级向导（P2）', () => {
  let app: App | null = null
  let host: HTMLElement | null = null

  beforeEach(() => {
    vi.stubGlobal('fetch', vi.fn(async (url: string) => {
      let body: unknown = {}
      if (url.includes('/devmodels')) {
        body = { 'acme-dtz341@3': managedModel(), local_m: localModel() }
      } else if (url.includes('/devreg')) {
        body = { d1: device() }
      } else if (url.includes('/discoveries')) {
        body = []
      }
      return {
        ok: true,
        status: 200,
        json: async () => body,
        text: async () => JSON.stringify(body),
      } as Response
    }))
  })

  afterEach(() => {
    app?.unmount()
    host?.remove()
    app = null
    host = null
    vi.unstubAllGlobals()
  })

  it('平台模型禁用编辑/删除并展示徽标；本地模型可编辑；批量升级向导可用', async () => {
    const pinia = createPinia()
    setActivePinia(pinia)
    useAuthStore().setAuth('tok', 'admin')
    host = document.createElement('div')
    document.body.appendChild(host)
    app = createApp(DeviceModels)
    app.use(pinia)
    app.mount(host)
    await flushUi()

    const items = [...host.querySelectorAll<HTMLButtonElement>('.model-item')]
    const managedItem = items.find(item => item.textContent?.includes('acme-dtz341@3'))
    const localItem = items.find(item => item.textContent?.includes('local_m'))
    expect(managedItem).toBeTruthy()
    expect(localItem).toBeTruthy()

    managedItem!.click()
    await nextTick()
    expect(host.querySelector<HTMLButtonElement>('.op-edit')?.disabled).toBe(true)
    expect(host.querySelector<HTMLButtonElement>('.op-del')?.disabled).toBe(true)
    expect(host.querySelector('.prov-bar')?.textContent).toContain('平台托管')
    expect(host.querySelector('.prov-link')?.getAttribute('href')).toBe(
      'https://platform.example/models/acme-dtz341',
    )

    localItem!.click()
    await nextTick()
    expect(host.querySelector<HTMLButtonElement>('.op-edit')?.disabled).toBe(false)
    expect(host.querySelector<HTMLButtonElement>('.op-del')?.disabled).toBe(false)

    const retargetBtn = [...host.querySelectorAll<HTMLButtonElement>('button')]
      .find(button => button.textContent?.includes('批量升级'))
    expect(retargetBtn).toBeTruthy()
    retargetBtn!.click()
    await nextTick()
    expect(host.querySelector('.retarget-zone')).toBeTruthy()
    expect(host.querySelector('.retarget-zone')?.textContent).toContain('需重启')
    const selects = host.querySelectorAll<HTMLSelectElement>('.retarget-zone select')
    const targetOptions = [...selects[1].options].map(option => option.value)
    expect(targetOptions).toContain('acme-dtz341@3')
    expect(targetOptions).toContain('local_m')
  })
})
