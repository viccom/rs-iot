// frontend-v2/src/lib/theme.ts
// v2 独立主题（AUV2-T4 / D5）：键 rsiot_admin_v2_theme，默认浅色；不与 v1 webhmi_theme 耦合。
import { ref } from 'vue'

export type ThemeName = 'light' | 'dark'

export const THEME_KEY = 'rsiot_admin_v2_theme'

export function resolveInitialTheme(saved: string | null): ThemeName {
  return saved === 'dark' ? 'dark' : 'light'
}

export function readStoredTheme(): ThemeName {
  if (typeof localStorage === 'undefined') return 'light'
  return resolveInitialTheme(localStorage.getItem(THEME_KEY))
}

export function persistTheme(theme: ThemeName): void {
  if (typeof localStorage === 'undefined') return
  localStorage.setItem(THEME_KEY, theme)
}

/** 同步到 documentElement[data-theme]（.app 自身再由组件绑定；两者并存便于嵌入宿主）。 */
export function applyTheme(theme: ThemeName): void {
  if (typeof document === 'undefined') return
  document.documentElement.dataset.theme = theme
}

const current = ref<ThemeName>(readStoredTheme())

export function useTheme() {
  function set(theme: ThemeName) {
    current.value = theme
    persistTheme(theme)
    applyTheme(theme)
  }
  return {
    theme: current,
    set,
    toggle: () => set(current.value === 'light' ? 'dark' : 'light'),
  }
}
