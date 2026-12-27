// frontend-v2/src/components/ui/ui.test.ts
// T3 红→绿起点：16 个 UI 基元各 1 条行为 + 1 条 a11y 断言。
import { describe, expect, it } from 'vitest'
import { mountWithPinia } from '../../test/mount'
import Button from './Button.vue'
import Badge from './Badge.vue'
import Card from './Card.vue'
import Tag from './Tag.vue'
import Kpi from './Kpi.vue'
import Chip from './Chip.vue'
import Search from './Search.vue'
import EmptyState from './EmptyState.vue'
import Toast from './Toast.vue'
import Segmented from './Segmented.vue'
import Tabs from './Tabs.vue'
import Table from './Table.vue'
import Drawer from './Drawer.vue'
import Modal from './Modal.vue'
import PageHead from './PageHead.vue'
import Skeleton from './Skeleton.vue'

describe('Button', () => {
  it('渲染主操作样式、图标与点击事件', async () => {
    let clicks = 0
    const w = mountWithPinia(Button, {
      props: { variant: 'primary', icon: 'refresh' },
      slots: { default: '刷新' },
      attrs: { onClick: () => clicks++ },
    })
    expect(w.classes()).toContain('primary')
    expect(w.find('svg.ico').exists()).toBe(true)
    expect(w.text()).toContain('刷新')
    await w.trigger('click')
    expect(clicks).toBe(1)
  })

  it('仅图标按钮必须给出可访问名称；disabled 原生禁用', () => {
    const w = mountWithPinia(Button, { props: { iconOnly: true, icon: 'x', label: '关闭', disabled: true } })
    expect(w.attributes('aria-label')).toBe('关闭')
    expect(w.attributes('disabled')).toBeDefined()
  })
})

describe('Badge / Tag', () => {
  it('Badge 以文字+色调表达状态', () => {
    const w = mountWithPinia(Badge, { props: { tone: 'bad' }, slots: { default: '故障' } })
    expect(w.classes()).toContain('bad')
    expect(w.text()).toBe('故障')
  })

  it('Tag managed 使用托管色（不靠纯色块，有文字）', () => {
    const w = mountWithPinia(Tag, { props: { variant: 'managed' }, slots: { default: '平台托管' } })
    expect(w.classes()).toContain('managed')
    expect(w.text()).toBe('平台托管')
  })
})

describe('Card', () => {
  it('标题前置图标、副标题与右侧操作插槽', () => {
    const w = mountWithPinia(Card, {
      props: { title: '数据链路', sub: '现场 → 历史', icon: 'workflow' },
      slots: { default: '<div class="body-slot">内容</div>', actions: '<button>刷新</button>' },
    })
    const head = w.find('.card-h')
    expect(head.find('svg.ico').exists()).toBe(true)
    expect(head.find('.sub').text()).toBe('现场 → 历史')
    expect(head.find('.right button').text()).toBe('刷新')
    expect(w.find('.card-b .body-slot').exists()).toBe(true)
  })
})

describe('Kpi', () => {
  it('数值/单位/趋势与告警色；sparkline 点数正确', () => {
    const w = mountWithPinia(Kpi, {
      props: { label: '活跃告警', icon: 'bell', value: 3, unit: '条', trend: 'P1 ×2', alert: true, spark: [1, 2, 3] },
    })
    expect(w.classes()).toContain('alert')
    expect(w.find('.value').text()).toContain('3')
    expect(w.find('.unit').text()).toBe('条')
    const d = w.find('svg.spark path').attributes('d') ?? ''
    expect(d.match(/[ML]/g)?.length).toBe(3)
  })

  it('label 使用图标且装饰性图标 aria-hidden', () => {
    const w = mountWithPinia(Kpi, { props: { label: '实时点位', icon: 'radio', value: '1,248' } })
    expect(w.find('.label').text()).toContain('实时点位')
    expect(w.find('.label svg').attributes('aria-hidden')).toBe('true')
  })
})

describe('Chip', () => {
  it('aria-pressed 表达筛选态并显示计数', async () => {
    const w = mountWithPinia(Chip, { props: { pressed: false, count: 5 }, slots: { default: '采集' } })
    expect(w.attributes('aria-pressed')).toBe('false')
    expect(w.find('.n').text()).toBe('5')
    await w.setProps({ pressed: true })
    expect(w.attributes('aria-pressed')).toBe('true')
  })
})

describe('Search', () => {
  it('输入即 emit update:modelValue', async () => {
    const w = mountWithPinia(Search, { props: { modelValue: '' } })
    await w.find('input').setValue('modbus')
    expect(w.emitted('update:modelValue')?.[0]).toEqual(['modbus'])
  })

  it('无可见 label 时 aria-label 取 placeholder', () => {
    const w = mountWithPinia(Search, { props: { modelValue: '', placeholder: '按实例名搜索' } })
    expect(w.find('input').attributes('aria-label')).toBe('按实例名搜索')
  })
})

describe('EmptyState / Toast / Skeleton', () => {
  it('EmptyState 说明原因与下一步并 role=status', () => {
    const w = mountWithPinia(EmptyState, { props: { title: '未绑定脚本目录', message: '配置目录源后可浏览' } })
    expect(w.attributes('role')).toBe('status')
    expect(w.text()).toContain('未绑定脚本目录')
    expect(w.text()).toContain('配置目录源后可浏览')
  })

  it('Toast show 态可见且 aria-live=polite', async () => {
    const w = mountWithPinia(Toast, { props: { show: false, message: '已保存' } })
    expect(w.attributes('aria-live')).toBe('polite')
    expect(w.classes()).not.toContain('show')
    await w.setProps({ show: true })
    expect(w.classes()).toContain('show')
    expect(w.text()).toBe('已保存')
  })

  it('Skeleton 行数与读屏状态', () => {
    const w = mountWithPinia(Skeleton, { props: { rows: 4 } })
    expect(w.findAll('.sk-line')).toHaveLength(4)
    expect(w.attributes('aria-label')).toBe('加载中')
    expect(w.findAll('.sk-line')[0].attributes('aria-hidden')).toBe('true')
  })
})

describe('Segmented', () => {
  it('选中态 aria-pressed 并 emit', async () => {
    const w = mountWithPinia(Segmented, {
      props: {
        modelValue: 'raw',
        options: [
          { value: 'raw', label: '原始' },
          { value: 'avg', label: '均值' },
        ],
        label: '聚合方式',
      },
    })
    expect(w.attributes('aria-label')).toBe('聚合方式')
    const btns = w.findAll('.seg-btn')
    expect(btns[0].attributes('aria-pressed')).toBe('true')
    await btns[1].trigger('click')
    expect(w.emitted('update:modelValue')?.[0]).toEqual(['avg'])
  })
})

describe('Tabs', () => {
  it('role/aria-selected 正确，→ 键切换', async () => {
    const w = mountWithPinia(Tabs, {
      props: {
        modelValue: 'models',
        tabs: [
          { value: 'models', label: '设备模型', count: 3 },
          { value: 'devreg', label: '设备注册' },
        ],
        label: '模型页签',
      },
    })
    expect(w.attributes('role')).toBe('tablist')
    const tabs = w.findAll('[role="tab"]')
    expect(tabs[0].attributes('aria-selected')).toBe('true')
    expect(tabs[0].find('.tag').text()).toBe('3')
    await tabs[0].trigger('keydown', { key: 'ArrowRight' })
    expect(w.emitted('update:modelValue')?.[0]).toEqual(['devreg'])
  })
})

describe('Table', () => {
  const columns = [
    { key: 'name', label: '实例', sortable: true },
    { key: 'points', label: '点位', numeric: true },
  ]
  const rows = [
    { name: 'mb_gateway', points: 28 },
    { name: 'ua_meters', points: 44 },
  ]

  it('渲染行/单元格并支持逐列插槽', () => {
    const w = mountWithPinia(Table, {
      props: { columns, rows },
      slots: { 'cell-name': '<b class="c-name">{{ params.row.name }}</b>' },
    })
    expect(w.findAll('tbody tr')).toHaveLength(2)
    expect(w.find('.c-name').text()).toBe('mb_gateway')
    expect(w.find('td.num').text()).toBe('28')
  })

  it('可排序列 aria-sort 切换并 emit sort；容器可横向滚动', async () => {
    const w = mountWithPinia(Table, { props: { columns, rows } })
    expect(w.find('.table-wrap').exists()).toBe(true)
    await w.find('th .sort-btn').trigger('click')
    expect(w.emitted('sort')?.[0]).toEqual([{ key: 'name', dir: 'asc' }])
    expect(w.find('th').attributes('aria-sort')).toBe('ascending')
    await w.find('th .sort-btn').trigger('click')
    expect(w.emitted('sort')?.[1]).toEqual([{ key: 'name', dir: 'desc' }])
  })

  it('空数据渲染可行动空态', () => {
    const w = mountWithPinia(Table, {
      props: { columns, rows: [], emptyTitle: '没有实例', emptyMessage: '新建采集实例后出现在这里' },
    })
    expect(w.find('.table-empty [role="status"]').text()).toContain('没有实例')
  })
})

describe('Drawer', () => {
  it('打开时渲染标题/图标/底部操作，Esc 与关闭按钮 emit close', async () => {
    const w = mountWithPinia(Drawer, {
      props: { open: true, title: '实例详情', sub: 'mb_gateway', icon: 'box', width: 'form' },
      slots: { default: '<div class="d-body">内容</div>', footer: '<button>保存</button>' },
    })
    expect(w.find('.drawer').classes()).toContain('form')
    expect(w.find('.drawer[role="dialog"]').attributes('aria-modal')).toBe('true')
    expect(w.find('.drawer-h h2').text()).toBe('实例详情')
    expect(w.find('.drawer-f button').text()).toBe('保存')
    await w.find('.drawer').trigger('keydown', { key: 'Escape' })
    expect(w.emitted('close')).toHaveLength(1)
    await w.find('.close').trigger('click')
    expect(w.emitted('close')).toHaveLength(2)
  })

  it('关闭态不渲染遮罩/面板', () => {
    const w = mountWithPinia(Drawer, { props: { open: false, title: '实例详情' } })
    expect(w.find('.drawer').exists()).toBe(false)
    expect(w.find('.scrim').exists()).toBe(false)
  })
})

describe('Modal', () => {
  it('取消在左、确认为右；危险动作红字；Esc=取消', async () => {
    const w = mountWithPinia(Modal, {
      props: { open: true, title: '删除实例', icon: 'trash', danger: true, confirmText: '删除' },
      slots: { default: '<ul class="cascade"><li>停止 task</li></ul>' },
    })
    const btns = w.findAll('.actions button')
    expect(btns[0].text()).toBe('取消')
    expect(btns[1].text()).toBe('删除')
    expect(btns[1].classes()).toContain('danger')
    expect(w.attributes('aria-modal')).toBe('true')
    await btns[0].trigger('click')
    expect(w.emitted('cancel')).toHaveLength(1)
    await w.find('.modal').trigger('keydown', { key: 'Escape' })
    expect(w.emitted('cancel')).toHaveLength(2)
    await btns[1].trigger('click')
    expect(w.emitted('confirm')).toHaveLength(1)
  })

  it('RV-24：busy 时确认/取消禁用，Esc 不触发 cancel', async () => {
    const w = mountWithPinia(Modal, {
      props: { open: true, title: '执行中', busy: true },
      slots: { default: '<p>处理中</p>' },
    })
    const btns = w.findAll('.actions button')
    expect(btns[0].attributes('disabled')).toBeDefined()
    expect(btns[1].attributes('disabled')).toBeDefined()
    await w.find('.modal').trigger('keydown', { key: 'Escape' })
    await btns[0].trigger('click')
    expect(w.emitted('cancel')).toBeUndefined()
  })
})

describe('PageHead', () => {
  it('h1 + 说明 + 右侧操作', () => {
    const w = mountWithPinia(PageHead, {
      props: { title: '总览', sub: '网关健康与活跃告警' },
      slots: { actions: '<button class="a">刷新</button>' },
    })
    expect(w.find('h1').text()).toBe('总览')
    expect(w.find('p').text()).toBe('网关健康与活跃告警')
    expect(w.find('.actions .a').exists()).toBe(true)
  })
})
