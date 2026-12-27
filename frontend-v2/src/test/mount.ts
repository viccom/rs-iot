// frontend-v2/src/test/mount.ts
// 组件挂载 helper（AUV2 计划 §3.1）：Pinia + 可选挂载选项。
import { mount, type MountingOptions } from '@vue/test-utils'
import { createPinia } from 'pinia'
import type { Component } from 'vue'

export function mountWithPinia(
  component: Component,
  options: MountingOptions<Record<string, unknown>> = {},
) {
  return mount(component, {
    ...options,
    global: {
      plugins: [createPinia()],
      ...(options.global ?? {}),
    },
  })
}
