// @vitest-environment jsdom
import { afterEach, describe, expect, it } from 'vitest'
import { createApp, nextTick, type App } from 'vue'
import { createPinia, setActivePinia } from 'pinia'
import ModelForm from './ModelForm.vue'
import type { DeviceModel } from '../../lib/devmeta'
import { useAuthStore } from '../../stores/auth'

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

describe('ModelForm 平台托管只读态（P2）', () => {
  let app: App | null = null
  let host: HTMLElement | null = null

  afterEach(() => {
    app?.unmount()
    host?.remove()
    app = null
    host = null
  })

  it('平台模型：输入/选择全禁用、隐藏保存、展示 provenance 与外链', async () => {
    const pinia = createPinia()
    setActivePinia(pinia)
    useAuthStore().setAuth('tok', 'admin')
    host = document.createElement('div')
    document.body.appendChild(host)
    app = createApp(ModelForm, { mode: 'update', modelValue: managedModel() })
    app.use(pinia)
    app.mount(host)
    await nextTick()

    const inputs = [...host.querySelectorAll<HTMLInputElement>('input')]
    expect(inputs.length).toBeGreaterThan(0)
    for (const input of inputs) expect(input.disabled).toBe(true)
    const selects = [...host.querySelectorAll<HTMLSelectElement>('select')]
    for (const select of selects) expect(select.disabled).toBe(true)
    expect(host.querySelector('.btn-add')?.hasAttribute('disabled')).toBe(true)
    expect(host.querySelector('.op-save')).toBeNull()
    expect(host.querySelector('.prov-readonly')?.textContent).toContain('平台托管')
    expect(host.querySelector('.prov-readonly')?.textContent).toContain('1.4.0')
    expect(host.querySelector('.prov-link')?.getAttribute('href')).toBe(
      'https://platform.example/models/acme-dtz341',
    )
  })
})
