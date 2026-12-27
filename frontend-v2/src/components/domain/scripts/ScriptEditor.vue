<!-- frontend-v2/src/components/domain/scripts/ScriptEditor.vue（复用 v1 frontend/src/components/lua/ScriptEditor.vue：CodeMirror 6 + Lua 高亮 + 行号） -->
<!-- lua 脚本编辑器（CodeMirror 6 wrapper；RV-28：readonly Compartment / 初始只读生效 / --iot-* 主题高亮 / 避免自发更新回环） -->
<script setup lang="ts">
import { onMounted, onUnmounted, ref, watch } from 'vue'
import { Compartment, EditorState, type Extension } from '@codemirror/state'
import { EditorView, lineNumbers } from '@codemirror/view'
import { HighlightStyle, StreamLanguage, syntaxHighlighting } from '@codemirror/language'
import { tags as t } from '@lezer/highlight'
import { lua } from '@codemirror/legacy-modes/mode/lua'

const props = defineProps<{
  /** 脚本内容（v-model）。 */
  modelValue: string
  /** 是否只读（加载中/托管包只读时）。 */
  readonly?: boolean
}>()
const emit = defineEmits<{
  /** 内容变更（v-model + dirty 标记）。 */
  (e: 'update:modelValue', value: string): void
  /** 内容改动（父组件标 dirty）。 */
  (e: 'dirty'): void
}>()

/** 编辑器挂载容器。 */
const host = ref<HTMLElement | null>(null)
let view: EditorView | null = null
/** 本次编辑器自己发出的文本（避免 modelValue 回写后再 toString 比较/重置）。 */
let lastEmitted = props.modelValue
/** RV-28：readonly 用 Compartment 切换，不销毁重建 EditorView（保留撤销历史/光标）。 */
const readonlyCompartment = new Compartment()
/** Lua StreamLanguage 单例（避免每次重建都新建语言实例）。 */
const luaLanguage = StreamLanguage.define(lua)

/** 语法高亮使用 v2 --iot-* 令牌，浅/深色主题自动适配（默认 HighlightStyle 是亮色写死色值）。 */
const luaHighlightStyle = HighlightStyle.define([
  { tag: [t.comment, t.lineComment, t.blockComment], color: 'var(--iot-muted)', fontStyle: 'italic' },
  { tag: [t.keyword, t.controlKeyword, t.definitionKeyword, t.moduleKeyword], color: 'var(--iot-primary)', fontWeight: '600' },
  { tag: [t.string, t.special(t.string)], color: 'var(--iot-success)' },
  { tag: [t.number, t.bool, t.null], color: 'var(--iot-warning)' },
  { tag: [t.operator, t.punctuation], color: 'var(--iot-text-2)' },
  { tag: [t.variableName, t.propertyName], color: 'var(--iot-text)' },
  { tag: t.function(t.variableName), color: 'var(--iot-info)' },
])

function extensions(readonly: boolean): Extension[] {
  return [
    lineNumbers(),
    luaLanguage,
    syntaxHighlighting(luaHighlightStyle),
    EditorView.lineWrapping,
    EditorView.theme({
      '&': { height: '100%', fontSize: '13px', backgroundColor: 'var(--iot-surface)' },
      '.cm-content': { fontFamily: 'var(--iot-mono)', color: 'var(--iot-text)' },
      '.cm-gutters': { backgroundColor: 'var(--iot-surface-2)', color: 'var(--iot-muted)', border: 'none' },
      '&.cm-focused': { outline: 'none' },
    }),
    EditorView.updateListener.of((u) => {
      if (!u.docChanged) return
      const text = u.state.doc.toString()
      lastEmitted = text
      emit('update:modelValue', text)
      emit('dirty')
    }),
    readonlyCompartment.of(EditorState.readOnly.of(!!readonly)),
  ]
}

onMounted(() => {
  if (!host.value) return
  lastEmitted = props.modelValue
  view = new EditorView({
    state: EditorState.create({ doc: props.modelValue, extensions: extensions(!!props.readonly) }),
    parent: host.value,
  })
})

/** 外部 modelValue 变化（切脚本/加载）时换 doc——自身输入回写（lastEmitted 相同）直接跳过。 */
watch(() => props.modelValue, (v) => {
  if (!view || v === lastEmitted) return
  lastEmitted = v
  if (view.state.doc.toString() !== v) {
    view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: v } })
  }
})

watch(() => props.readonly, (ro) => {
  view?.dispatch({ effects: readonlyCompartment.reconfigure(EditorState.readOnly.of(!!ro)) })
})

onUnmounted(() => {
  view?.destroy()
  view = null
})
</script>

<template>
  <div ref="host" class="cm-host" :class="{ readonly }" />
</template>

<style scoped>
.cm-host {
  height: 100%; min-height: 320px;
  border: 1px solid var(--iot-border); border-radius: var(--iot-radius);
  overflow: hidden; background: var(--iot-surface);
}
.cm-host :deep(.cm-editor) { height: 100%; }
.cm-host :deep(.cm-scroller) { overflow: auto; }
.readonly { opacity: 0.7; }
</style>
