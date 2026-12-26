<script setup lang="ts">
// 设计规范（AUV2-T13；FIX3）：颜色令牌/字号与间距（含间距条）/对比度实算/组件样例（含表单行）+ 查看标准文档；值从当前主题实时读取。
import { computed, nextTick, onMounted, ref, watch } from 'vue'
import PageHead from '../components/ui/PageHead.vue'
import Card from '../components/ui/Card.vue'
import Button from '../components/ui/Button.vue'
import Badge from '../components/ui/Badge.vue'
import Tag from '../components/ui/Tag.vue'
import Chip from '../components/ui/Chip.vue'
import Toast from '../components/ui/Toast.vue'
import { CONTRAST_PAIRS, contrastRatio } from '../lib/configModel'
import { useTheme } from '../lib/theme'

const SWATCHES = [
  { token: '--iot-bg', label: '页面底' },
  { token: '--iot-surface', label: '面板' },
  { token: '--iot-surface-2', label: '表头/次级' },
  { token: '--iot-border', label: '分隔' },
  { token: '--iot-text', label: '正文' },
  { token: '--iot-muted', label: '辅助文字' },
  { token: '--iot-primary', label: '主色' },
  { token: '--iot-primary-soft', label: '选中底' },
  { token: '--iot-success', label: '成功' },
  { token: '--iot-warning', label: '降级' },
  { token: '--iot-danger', label: '故障' },
  { token: '--iot-info', label: '提示' },
] as const

const values = ref<Record<string, string>>({})

function readTokens() {
  const el = document.querySelector('.app') as HTMLElement | null
  if (!el) return
  const cs = getComputedStyle(el)
  const out: Record<string, string> = {}
  for (const s of SWATCHES) out[s.token] = cs.getPropertyValue(s.token).trim()
  for (const p of CONTRAST_PAIRS) {
    if (!out[p.fg]) out[p.fg] = cs.getPropertyValue(p.fg).trim()
    if (!out[p.bg]) out[p.bg] = cs.getPropertyValue(p.bg).trim()
  }
  values.value = out
}

const { theme } = useTheme()
onMounted(readTokens)
watch(theme, () => void nextTick(readTokens))

const contrasts = computed(() =>
  CONTRAST_PAIRS.map((p) => {
    const fg = values.value[p.fg]
    const bg = values.value[p.bg]
    const ratio = fg && bg ? contrastRatio(fg, bg) : 0
    return { ...p, fg, bg, ratio, pass: ratio >= p.min }
  }),
)

const TYPE_SCALE = [11, 12, 13, 14, 15, 16, 20, 24]
const SPACING = [4, 8, 16, 24, 32]

const toast = ref({ show: false, message: '', tone: 'info' as 'info' | 'bad' })
function showDoc() {
  toast.value = { show: true, message: '标准文档：docs/designs/2026-12-24-frontend-design-system.md', tone: 'info' }
  setTimeout(() => (toast.value.show = false), 3200)
}
</script>

<template>
  <PageHead title="设计规范" sub="标准 v1 令牌与组件样例 · 与 device-model-platform、iot-script-hub 同一套取值">
    <template #actions><Button icon="book" @click="showDoc()">查看标准文档</Button></template>
  </PageHead>

  <Card title="颜色令牌" icon="palette" sub="--iot-*（作用域 .app；深色由 data-theme=dark 覆盖）">
    <div class="swatches">
      <div v-for="s in SWATCHES" :key="s.token" class="swatch">
        <div class="c" :style="{ background: `var(${s.token})` }" />
        <div class="t"><b>{{ s.label }}</b><span>{{ s.token }}</span><div class="mono cell-sub">{{ values[s.token] || '—' }}</div></div>
      </div>
    </div>
  </Card>

  <div class="grid two" style="margin-top: 16px">
    <Card title="字号与间距" icon="type" sub="基准 13px；间距 4 的倍数">
      <div class="type-scale">
        <span v-for="n in TYPE_SCALE" :key="n" :style="{ fontSize: `${n}px` }">{{ n }}px</span>
      </div>
      <div style="display: flex; gap: 4px; align-items: flex-end; margin-top: 12px; height: 32px">
        <span
          v-for="n in SPACING"
          :key="n"
          :style="{ width: `${n}px`, height: `${Math.max(8, Math.round(n * 0.75))}px`, background: 'var(--iot-primary)' }"
          :title="`间距 ${n}`"
        />
        <span class="cell-sub" style="margin-left: 10px">4 · 8 · 16 · 24 · 32</span>
      </div>
      <p class="cell-sub" style="margin-top: 10px">基准 13px · 行高 1.5 · 表格行高 36px · 间距取 4 的倍数 · 圆角 8/6 · 侧栏 232px</p>
    </Card>

    <Card title="对比度（实算）" icon="contrast" sub="WCAG 相对亮度公式 · 正文目标 ≥ 4.5，主色目标 ≥ 7">
      <div class="table-wrap">
        <table>
          <thead><tr><th>组合</th><th class="num">对比度</th><th>判定</th></tr></thead>
          <tbody>
            <tr v-for="c in contrasts" :key="c.label">
              <td>{{ c.label }}<div class="cell-sub mono">{{ c.fg }} / {{ c.bg }}</div></td>
              <td class="num mono">{{ c.ratio.toFixed(2) }}</td>
              <td><Badge :tone="c.pass ? 'ok' : 'bad'">{{ c.pass ? `≥ ${c.min} 通过` : `< ${c.min} 不达标` }}</Badge></td>
            </tr>
          </tbody>
        </table>
      </div>
    </Card>
  </div>

  <Card title="组件样例" icon="layers" sub="按钮/徽标/标签/chips" style="margin-top: 16px">
    <div class="demo-row">
      <span class="lbl">按钮</span>
      <Button variant="primary" icon="check">主操作</Button>
      <Button icon="edit">次操作</Button>
      <Button size="sm">表格内 28</Button>
      <Button variant="danger" icon="trash">危险</Button>
      <Button icon="x" icon-only label="关闭" />
    </div>
    <div class="demo-row">
      <span class="lbl">状态徽标</span>
      <Badge tone="ok">运行中</Badge><Badge tone="warn">降级</Badge><Badge tone="bad">故障</Badge><Badge tone="off">已停止</Badge><Badge tone="info">提示</Badge>
    </div>
    <div class="demo-row">
      <span class="lbl">标签 / chips</span>
      <Tag>本地</Tag><Tag variant="managed">平台托管</Tag><Tag variant="env">开发环境</Tag>
      <Chip :pressed="true" :count="3">采集</Chip><Chip :pressed="false">加工</Chip>
    </div>
    <div class="demo-row">
      <span class="lbl">表单</span>
      <input class="input" value="15" style="width: 96px" aria-label="示例数值" readonly />
      <span class="cell-sub">帮助文字标注来源与优先级</span>
      <input class="input" value="只读值" style="width: 96px" aria-label="示例只读" readonly />
    </div>
    <p class="cell-sub" style="margin-top: 10px">
      标准文档：仓库 <span class="mono">docs/designs/2026-12-24-frontend-design-system.md</span>（§3–§6 视觉/信息架构基线）；原型 <span class="mono">2026-12-24-admin-ui-redesign-prototype.html</span>。
    </p>
  </Card>
  <Toast :show="toast.show" :message="toast.message" :tone="toast.tone" />
</template>
