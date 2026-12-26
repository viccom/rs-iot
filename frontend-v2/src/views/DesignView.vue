<script setup lang="ts">
// 设计规范（AUV2-T13）：颜色令牌/字号与间距/对比度实算/组件样例；值从当前主题实时读取。
import { computed, nextTick, onMounted, ref, watch } from 'vue'
import PageHead from '../components/ui/PageHead.vue'
import Card from '../components/ui/Card.vue'
import Button from '../components/ui/Button.vue'
import Badge from '../components/ui/Badge.vue'
import Tag from '../components/ui/Tag.vue'
import Chip from '../components/ui/Chip.vue'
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
const SPACING = [4, 8, 12, 16, 24, 32]
</script>

<template>
  <PageHead title="设计规范" sub="rs-iot 体系前端设计标准 v1（Console 变体）· 令牌实时取当前主题；与 DMP/Hub 同一套令牌基线" />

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
      <div class="chips" style="margin-top: 12px">
        <span v-for="n in SPACING" :key="n" class="tag">间距 {{ n }}</span>
      </div>
      <p class="cell-sub" style="margin-top: 10px">表格行 36px（紧凑 32）· 按钮 32/28 · 抽屉 480/880/980 · 圆角 8/6</p>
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
    <p class="cell-sub" style="margin-top: 10px">
      标准文档：仓库 <span class="mono">docs/designs/2026-12-24-frontend-design-system.md</span>（§3–§6 视觉/信息架构基线）；原型 <span class="mono">2026-12-24-admin-ui-redesign-prototype.html</span>。
    </p>
  </Card>
</template>
