<script setup lang="ts">
// 我的发布 / 申请发布到市场（FIX4）：云端账户占位 + 本地导出入口
//（模型 → GET /devmodel/{id}/export；本地脚本 → POST /lua/packages/pack → .luapkg 下载）。
import { computed, reactive, ref, watch } from 'vue'
import Drawer from '../ui/Drawer.vue'
import Button from '../ui/Button.vue'
import Badge from '../ui/Badge.vue'
import Toast from '../ui/Toast.vue'
import { exportModel } from '../../api/models'
import { packPackage } from '../../api/scripts'
import { saveBlob } from '../../api/http'

export interface PublishTarget {
  kind: 'model' | 'script'
  id: string
}

const props = defineProps<{ open: boolean; target: PublishTarget | null }>()
const emit = defineEmits<{ close: [] }>()

const busy = ref(false)
const toast = ref({ show: false, message: '', tone: 'info' as 'info' | 'bad' })
function showToast(message: string, tone: 'info' | 'bad' = 'info') {
  toast.value = { show: true, message, tone }
  setTimeout(() => (toast.value.show = false), 3000)
}

const pack = reactive({ publisher: 'local', name: '', version: '1.0.0', name_label: '', description: '', license: 'MIT' })
watch(
  () => [props.open, props.target] as const,
  ([open, t]) => {
    if (open && t?.kind === 'script') {
      pack.name = t.id
      pack.name_label = t.id
      pack.description = ''
      pack.version = '1.0.0'
    }
  },
)

const packId = computed(() => `${pack.publisher}/${pack.name}`)

async function exportLocal() {
  const t = props.target
  if (!t) {
    showToast('尚未选择本地模型或脚本；我的发布列表需云端账户接入后可用（占位）')
    return
  }
  busy.value = true
  try {
    if (t.kind === 'model') {
      const r = await exportModel(t.id)
      saveBlob(r.blob, r.filename || `${t.id}.model.json`)
      showToast(`已导出模型 ${t.id}（JSON，去 provenance）`)
    } else {
      if (!/^[a-z0-9_-]+$/.test(pack.publisher) || !/^[a-z0-9_-]+$/.test(pack.name)) {
        throw new Error('发布者与脚本名仅允许小写字母/数字/下划线/连字符')
      }
      const r = await packPackage({
        name: pack.name,
        id: packId.value,
        version: pack.version,
        name_label: pack.name_label || pack.name,
        description: pack.description || '',
        license: pack.license || 'MIT',
      })
      saveBlob(r.blob, r.filename || `${packId.value.replace('/', '__')}-${pack.version}.luapkg`)
      showToast(`已打包 ${pack.name} → ${r.filename || '.luapkg'}（manifest v1 校验通过）`)
    }
  } catch (e) {
    showToast(e instanceof Error ? e.message : '导出失败', 'bad')
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <Drawer
    :open="open"
    :title="target ? `申请发布到市场 · ${target.id}` : '我的发布'"
    :sub="target ? `${target.kind === 'model' ? '设备模型平台（DMP）' : '脚本商店（Hub）'} · 云端账户待接入` : '云端账户体系待接入'"
    icon="upload"
    width="normal"
    @close="emit('close')"
  >
    <div style="margin-bottom: 10px"><Badge tone="warn">未接入云端账户</Badge></div>
    <p class="cell-sub" style="font-size: 13px; line-height: 1.7">
      需在 Hub / DMP 注册发布者并获取发布凭据；云端账户体系待接入。rs-iot 网关不作为账号中心，也不在浏览器中保存云端密码或发布令牌——后续应由网关配置 / secrets 注入发布凭据。
    </p>
    <ol class="pub-steps">
      <li><b>本地导出与规范校验</b>：模型导出 JSON（<span class="mono">GET /devmodel/{id}/export?strip_provenance=true</span>）、Lua 脚本打包为 <span class="mono">.luapkg</span>（<span class="mono">POST /lua/packages/pack</span>，manifest v1 校验）。当前可由下方按钮导出本地副本。</li>
      <li><b>云端发布者账户</b>：Hub 已有 Publish / Review 雏形；DMP 账户体系待补齐。</li>
      <li><b>提交与审核</b>：经云端发布接口提交、审核、上架；当前不伪造登录与提交流程。</li>
    </ol>

    <template v-if="target?.kind === 'script'">
      <div class="sec-title">打包参数 <span class="cell-sub">POST /lua/packages/pack</span></div>
      <div class="field"><label for="pub-pub">发布者</label><input id="pub-pub" v-model="pack.publisher" class="input" /></div>
      <div class="field"><label for="pub-name">脚本名（目录名）</label><input id="pub-name" v-model="pack.name" class="input" /></div>
      <div class="field"><label for="pub-ver">版本（SemVer）</label><input id="pub-ver" v-model="pack.version" class="input" /></div>
      <div class="field"><label for="pub-label">名称</label><input id="pub-label" v-model="pack.name_label" class="input" /></div>
      <div class="field"><label for="pub-desc">描述</label><input id="pub-desc" v-model="pack.description" class="input" /></div>
      <div class="field"><label for="pub-lic">许可证</label><input id="pub-lic" v-model="pack.license" class="input" /></div>
    </template>

    <p v-if="target" class="note" style="margin-top: 12px">
      目标：<span class="mono">{{ target.kind }}:{{ target.id }}</span> · 本地导出入口见下方按钮（导出 .model.json / .luapkg）。
    </p>
    <p v-else class="note" style="margin-top: 12px">
      你还没有云端发布记录。接入云端账户后，这里将展示「草稿 / 审核中 / 已发布 / 被驳回」列表。
    </p>

    <template #footer>
      <Button @click="emit('close')">关闭</Button>
      <Button icon="download" :disabled="busy" @click="exportLocal()">{{ target?.kind === 'script' ? '打包导出 .luapkg' : '导出本地副本' }}</Button>
    </template>
  </Drawer>
  <Toast :show="toast.show" :message="toast.message" :tone="toast.tone" />
</template>
