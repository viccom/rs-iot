// frontend/src/types.ts

/** rs-iot 实例状态。来源：`GET /api/v1/inst/stats`（经 gateway `/api/rsiot/api/v1/inst/stats`）。 */
export interface InstanceStat {
  /** 实例 ID。 */
  inst_id: string
  /** 插件 app_code（如 "modbusClient"）。 */
  app_code: string
  /** 宿主类型："builtin" / "external"。 */
  host_kind: string
  /** 进程级状态：running / stopped / failed / starting / stopping（serde lowercase）。 */
  state: string
  /** 插件级 health（lux stat:<inst> JSON），无则 null。 */
  health: InstanceHealth | null
}

/** 实例 health 快照（来源：rs-iot `db::stat::InstanceStat`）。 */
export interface InstanceHealth {
  /** health 维度："running" / "degraded" / "stopped"。 */
  status: string
  /** 累计活动成功次数（counter）。 */
  tick_count: number
  /** 累计活动失败次数（counter）。 */
  fail_count: number
  /** 最近一次活动墙上时间（unix 秒）。 */
  last_activity_ts: number
  /** 最近一次活动耗时（毫秒）。 */
  last_activity_duration_ms: number
  /** 最近一次失败原因（成功时清空）。 */
  last_err: string
  /** 运行时上报设备清单（luaClient stat extra；旧后端无此字段 → 前端按空集降级）。 */
  runtime_devices?: string[]
  /** 采集组计数（T1.5：GroupScheduler 写 stat extra.collect_groups；旧后端无此字段）。 */
  collect_groups?: Record<string, CollectGroupHealth>
}

/** 采集组健康（T1.5：stat `extra.collect_groups` 的单组计数）。 */
export interface CollectGroupHealth {
  /** 组采集周期（毫秒）。 */
  interval_ms: number
  /** 成功采集拍数（counter）。 */
  tick_count: number
  /** 失败拍数（counter）。 */
  fail_count: number
  /** 最近一次组采集耗时（毫秒）。 */
  last_duration_ms: number
}

/** SSE `log` 事件 payload（与 `/api/v1/logs/recent` 同构）。ts 为 ISO8601 字符串。 */
export interface LogEntry {
  ts: string
  level: string
  target: string
  message: string
  fields?: Record<string, string>
  /** 前端注入的稳定 key（store 入队/补拉时分配；后端不回传）。 */
  seq?: number
}

/** SSE `packet` 事件 payload。ts 为 ISO8601 字符串。 */
export interface PacketEntry {
  inst_id: string
  dir: 'tx' | 'rx'
  hex: string
  ts: string
  /** 前端注入的稳定 key（同 LogEntry.seq）。 */
  seq?: number
}

/** SSE `state` 事件 payload。ts 为 ISO8601 字符串。 */
export interface StateEvent {
  inst_id: string
  state: string
  app_code: string
  host_kind: string
  ts: string
}

/** 告警动作（SSE `alarm` 事件 action 字段，后端 AlarmAction serde 小写）。
 *  ack = 已确认（告警仍活跃，ALM-T3）。 */
export type AlarmAction = 'fire' | 'clear' | 'ack'

/**
 * SSE `alarm` 事件 payload（Q12 告警最小闭环，spec §1.1）。
 *
 * fire/clear 双向同一事件（action 区分）——一次 `addEventListener("alarm")` 覆盖两向，
 * 多客户端视图经 clear 帧收敛一致。source 由宿主从实例 ID 注入（脚本不可伪造）；
 * ts 为 ISO8601 字符串。**事件不带 count**（计数事实源在宿主清单——前端 upsert
 * 保留已见值，全量准确值靠 `GET /alarms` 拉取/重连兜底）。
 */
export interface AlarmEvent {
  action: AlarmAction
  key: string
  level: string
  source: string
  /** 关联设备 ID（V2G-G8；脚本显式传入且宿主校验归属。内建系统告警 → null）。 */
  devid?: string | null
  message: string
  /** 首次触发（ALM-T3；旧后端缺失时回退 ts）。 */
  first_ts?: string
  /** 确认人（未确认 → 缺失/undefined）。 */
  ack_by?: string | null
  /** 首次确认时间。 */
  ack_ts?: string | null
  ts: string
}

/** 活跃告警条目（`GET /api/v1/alarms` 清单项，后端按 ts 倒序）。count 为累计触发次数。 */
export interface AlarmItem {
  key: string
  level: string
  source: string
  /** 关联设备 ID（V2G-G8；未关联 → null）。 */
  devid?: string | null
  message: string
  /** 首次触发（ALM-T1）。 */
  first_ts: string
  ts: string
  count: number
  /** 确认人（未确认 → null）。 */
  ack_by?: string | null
  /** 首次确认时间（未确认 → null）。 */
  ack_ts?: string | null
}

/** 点级质量档（QLY；对齐后端 `Quality` serde lowercase）。 */
export type QualityLevel = 'good' | 'uncertain' | 'bad'

/** rtdata cell 第 4 位（QLY）：`[quality, reason?]`——质量与 cell[0] ts 同源（R3 裁决）。 */
export type QualityCell = [QualityLevel, string?]

/** rtdata cell：`[ts, localTime, value]` 或 `[ts, localTime, value, [quality, reason?]]`
 *  （经 lux JSON 序列化，数值可能是字符串；无质量点保持三元组）。 */
export type RtdataCell = [number, string, string | number, QualityCell?]

/** 点级质量（SSE `rtdata` 帧 `quality` 值；后端只发非 good 条目）。 */
export interface TagQuality {
  q: QualityLevel
  reason?: string
}

/** rtdata 事件带的单设备最新值（后端 RtdataSample，pipeline 按 dev 聚合）。
 *  values 值对标 SampleValue serde untagged：数字/布尔/字符串；**`null` = 坏质量点**
 *  （后端 `SampleValue::Null`——值不可信，质量见同 tag 的 `quality`，前端不覆盖有效值）。 */
export interface RtdataSample {
  devid: string
  values: Record<string, string | number | boolean | null>
  /** 该 dev 本批最后一笔的 Unix 秒时间戳。 */
  ts: number
  /** 可选点级质量（QLY-T-Q4；缺失 = 全 good）。key 同 `values`（tag）。 */
  quality?: Record<string, TagQuality>
}

/** rtdata 变更通知事件（SSE `rtdata` kind，pipeline flush_batch 批次级聚合）。
 *  dev_ids 去重 + 截断 50；count 是本批真实 Sample 条数（未截断；多 tag 的 Sample 记 1）。
 *  Q6 带值扩展：samples 按 dev 聚合携带最新值（与 dev_ids 同步截断）——前端直用即时
 *  刷新；lagged 丢帧 / 截断 / 旧后端缺失时数据不全或没有，仍靠既有 2s 轮询 /rtdatas
 *  兜底（可选字段零破坏）。 */
export interface RtdataEvent {
  dev_ids: string[]
  count: number
  /** 按 dev 聚合的最新值（旧后端无此字段 → 可选，缺失时回退纯轮询语义）。 */
  samples?: RtdataSample[]
  ts: string
}

/** 插件实例方向（对标 AppType serde：lowercase "south"/"north"，实测后端 reject "South"）。 */
export type AppType = 'south' | 'north'

/** 宿主形态（对标 HostKind serde：lowercase "builtin"/"external"）。 */
export type HostKind = 'builtin' | 'external'

/** 变量规格（对标 ChildSpec：label/value/type）。type 为 "float"/"int"/"bool" 等。 */
export interface ChildSpec {
  label: string
  value: string
  type: string
}

/** 设备规格（旧内联形态；M-2 起仅 /api/v1/devices 聚合视图使用——点表权威在设备模型）。 */
export interface DeviceSpec {
  label: string
  value: string
  children: ChildSpec[]
  slave_id?: number | null
  model?: string
  runtime?: boolean
  owner_inst?: string
  inst_id?: string
}

/** 设备绑定（M-2 起 `InstConfig.devices` 元素）——实例只绑定 devreg 全局设备。 */
export interface DeviceBinding {
  devid: string
  bind: Record<string, string>
}

/**
 * 插件实例配置（对标 InstConfig）。app_config 为任意 JSON（各插件自行解析：
 * modbus/lua/opcua/s7 各自字段）。经 `GET /insts` 拉取、`POST /inst/set` 整包写。
 * M-2：devices 为绑定列表（devid 引用设备注册表，点表来自设备模型）。
 */
export interface InstConfig {
  inst_id: string
  inst_name: string
  app_code: string
  app_type: AppType
  auto_start: boolean
  app_config: Record<string, unknown>
  devices: DeviceBinding[]
  host_kind: HostKind
}

/** 实例配置表（GET /insts 返回：inst_id → InstConfig）。 */
export type InstanceConfigs = Record<string, InstConfig>

/** sysstatus.process 子结构（进程级现采，process_metrics）。 */
export interface SysProcessInfo {
  uptime_secs?: number
  cpu_pct?: number
  mem_bytes?: number
}

/** sysstatus.metrics 子结构（前端消费子集——后端另有 ctl、mqtt 等字段，索引签名兜底）。 */
export interface SysMetricsInfo {
  pipeline_processed_count?: number
  hub?: { depth_last?: number; depth_max?: number }
  [k: string]: unknown
}

/** 历史引擎七计数器（sysstatus.history.stats；与 /metrics rs_iot_history_* family 同源）。
 *  P6 扩展字段（deadband_evaluated/errors_by_kind）全可选——旧后端缺省，
 *  UI 按"缺字段省略行"降级（ed54a6d 四件同惯例）。 */
export interface HistoryStats {
  sent: number
  written: number
  dropped: number
  deadbanded: number
  skipped: number
  lane_mismatch: number
  errors: number
  /** 死区评估计数（deadband=Some 标签的数值点；削减率分母，P2/P6）。 */
  deadband_evaluated?: number
  /** 写错误按行分型计数（五桶 memory_budget/cardinality/wal_disk/closed/other；
   *  Σkind == errors 不变量，P3/P6）。 */
  errors_by_kind?: Record<string, number>
}

/**
 * sysstatus.history 子结构（历史引擎可见性，routes_sys.rs）。
 * engine 三态：feature off 或 enabled=false → "disabled"；init 失败 →
 * "init_failed"；成功 → "ok"。stats 与 "ok" 成对出现（非 ok 恒 null）。
 * P6 治理字段（内存水位/series/archived_tags/deadbands）仅 engine ok 时
 * 输出、非 ok 整体省略（省略语义而非 null）——全部可选，旧后端降级安全。
 */
export interface SysStatusHistory {
  feature: boolean
  enabled: boolean
  engine: 'ok' | 'disabled' | 'init_failed'
  stats: HistoryStats | null
  /** 内存水位（引擎口径，HistoryTelemetry；MiB 换算展示）。 */
  memory_used_bytes?: number
  memory_budget_bytes?: number
  /** 引擎内活跃 series 数。 */
  series?: number
  /** 归档白名单计数（effective() history=true）。 */
  archived_tags?: number
  /** 死区削减（evaluated=评估点计数；ratio=deadbanded/evaluated，分母 0 时 0）。 */
  deadbands?: { evaluated: number; ratio: number }
}

/** GET /sysstatus 响应（前端消费子集；索引签名容忍后端增字段与旧后端缺块）。 */
export interface SysStatus {
  status?: string
  dbsize?: number
  process?: SysProcessInfo
  metrics?: SysMetricsInfo
  /** 旧后端（HEAD 7b9aef0 之前）无此块 → undefined，前端按 "—" 降级。 */
  history?: SysStatusHistory
  [k: string]: unknown
}

/** lua 资产内容回读（GET /lua/script?name=&kind=；kind=lib 为站点共享库）。 */
export interface LuaScript {
  name: string
  content: string
  size: number
  mtime?: number | null
  /** 资产类型：缺省 script（scripts/<名>/main.lua）| lib（scripts/_lib/<org>/...） */
  kind?: 'script' | 'lib'
}

/** lua 脚本历史版本（GET /lua/script/versions，按 ts 降序）。 */
export interface LuaVersion {
  ts: number
  size: number
}

/** lua 脚本清单项（含前端反查的关联实例数）。 */
export interface LuaScriptListItem {
  name: string
  /** 关联该脚本的 lua 实例数（前端从 instances 按 app_config.script==name 反查）。 */
  instanceCount: number
}

/**
 * serve 事件流帧（无 `event:` 头，kind 在 JSON body 内）。
 *
 * 与 rs-iot 的 SSE 不同（rs-iot 每帧带 `event:` 头、前端走
 * `addEventListener(kind)`）；serve 的 SSE 是裸 NDJSON，前端用 `onmessage` 接
 * 全部帧后按 body 内的 `kind` 分发。索引签名保留未知字段（usage /
 * completion_summary 等），避免 serve 新增 kind 时前端 parse 失败。
 */
export interface ServeEvent {
  /** 事件种类：turn_started / turn_phase / reasoning / text / tool_dispatch / tool_result / approval_request / turn_done 等。 */
  kind: string
  /** text / reasoning kind 的文本片段（增量）。 */
  text?: string
  /** turn_phase kind 的阶段标识。 */
  phase?: string
  /** tool_dispatch / tool_result 的工具调度元信息（serve eventwire.Tool）。 */
  tool?: {
    id: string
    name: string
    /** dispatch 携带的调用参数（字符串，常为 JSON 编码）。 */
    args?: string
    /** result 携带的工具输出（字符串，常为 JSON 或文本）。 */
    output?: string
    /** result 携带的错误信息（非空串表示工具失败——对标 serve `tool.err`）。 */
    err?: string
    /** dispatch 是否只读（不触发审批）。 */
    readOnly?: boolean
    /** partial 流式分片标记（serve tool.partial）。 */
    partial?: boolean
    /** 工具运行耗时（毫秒，result 携带）。 */
    durationMs?: number
    [k: string]: unknown
  }
  /** approval_request 的审批载荷（serve `eventwire.Approval`：写操作触发）。 */
  approval?: { id: string; tool: string; subject?: string; reason?: string; kind?: string }
  /** ask_request 的结构化提问载荷（serve `eventwire.Ask`：AI 主动向用户提问，需回答才能继续）。 */
  ask?: {
    id: string
    questions: AskQuestion[]
  }
  [k: string]: unknown
}

/** serve `eventwire.AskOption`：一个选项（label/description）。 */
export interface AskOption {
  label: string
  description?: string
}

/** serve `eventwire.AskQuestion`：一个问题（多选/单选）。 */
export interface AskQuestion {
  id: string
  header?: string
  prompt: string
  options: AskOption[]
  multi?: boolean
}

/** serve `eventwire.AskAnswer`：对单个问题的回答（selected = 选中的 label 列表）。 */
export interface AskAnswer {
  question_id: string
  selected: string[]
}

/** LLM 供应商视图（gateway /api/agent/providers；密钥只报有无，不回传内容）。 */
export interface LLMProvider {
  /** 供应商名（[[providers]] name，如 "deepseek"）。 */
  name: string
  /** 协议族："openai" | "anthropic"（openai 兼容缺省）。 */
  kind: string
  /** API 基址（如 "https://api.deepseek.com/anthropic"）。 */
  base_url: string
  /** 可用模型 ID 列表。 */
  models: string[]
  /** 条目自带缺省模型（default 字段；缺省 Reasonix 取 models[0]）。 */
  default?: string
  /** 密钥环境变量名（.env 键）。 */
  api_key_env: string
  /** 密钥是否已配置（.env 有非空值）。 */
  has_key: boolean
}

/** 工作区目录项（gateway /api/agent/workspace，reasonix @ 引用选择器数据源）。 */
export interface WorkspaceEntry {
  name: string
  is_dir: boolean
}

/** 单条聊天消息（对标 zacp ChatMessage，简化）。一条 assistant 消息聚合一个 turn。 */
export interface ChatMessage {
  /** 自增 ID（前端分配，无持久化）。 */
  id: number
  /** 角色：用户输入 / 助手回复。 */
  role: 'user' | 'assistant'
  /** 文本内容（assistant 消息由多个 text 事件增量拼接）。 */
  text: string
  /** 推理过程（reasoning 事件累积，可选）。 */
  reasoning?: string
  /** 系统提示（notice 事件归集，如 capability proxy 路由信息；历史回放不回填）。 */
  notices?: string[]
  /** 本轮调用的工具列表（tool_dispatch 建立、tool_result 填充结果）。 */
  toolCalls?: ToolCallEntry[]
}

/** ChatMessage.toolCalls 元素类型（对标 serve eventwire.Tool 的前端投影）。 */
export interface ToolCallEntry {
  /** 工具调度 ID（serve tool.id，跨 dispatch/result 配对）。 */
  id: string
  /** 工具名（serve tool.name，如 rsiot_read_tags）。 */
  name: string
  /** 调用参数（dispatch 携带，字符串原样——常为 JSON 编码）。 */
  args?: string
  /** 工具输出（result 携带，字符串原样——常为 JSON 或文本）。 */
  result?: string
  /** 工具失败标记（result.err 非空时为 true）。 */
  error?: boolean
  /** 工具失败原因（result.err 原文，error=true 时展示）。 */
  errorMsg?: string
  /** 工具调用耗时（毫秒，result 携带）。 */
  durationMs?: number
}

/**
 * serve 历史会话条目（GET /sessions，对标 serve sessionEntry，serve.go:1481-1487）。
 *
 * serve 是单会话进程：一个进程=一个活动会话，sessions 列表是磁盘上所有会话文件
 * 的扫描结果（含 current 标记当前活动会话）。切换会话=用 path 调 POST /resume，
 * 把整个进程的 active session 换成目标。
 */
export interface ServeSession {
  /** 会话名（文件名去 .jsonl 后缀）。 */
  name: string
  /** 会话文件绝对路径（POST /resume 用它定位）。 */
  path: string
  /** LLM 生成的短标题（可选）。 */
  title?: string
  /** 消息轮数（可选）。 */
  turns?: number
  /** 是否当前活动会话（前端据此高亮 + 启动恢复定位）。 */
  current?: boolean
}

/** serve 可选模型条目（GET /models，对标 serve modelEntry，serve.go:1264-1271）。 */
export interface ServeModel {
  /** 模型引用（`provider/model` 格式，submit `/model <ref>` 用它）。 */
  ref: string
  /** provider 名。 */
  provider: string
  /** 模型名。 */
  model: string
  /** provider kind（如 anthropic/openai）。 */
  kind?: string
  /** 是否当前活动模型。 */
  active?: boolean
  /** 是否默认模型。 */
  default?: boolean
}

/** serve 工具审批模式三档（POST /tool-approval-mode body {mode}，serve.go:1079）。 */
export type ToolApprovalMode = 'ask' | 'auto' | 'yolo'

/**
 * serve 当前会话状态快照（GET /status，serve.go:1370-1384）。
 *
 * 4 个控件的初始态来源：plan（Plan Mode）/toolApprovalMode（权限模式）。
 * 模型 active 态从 ServeModel.active 取；effort **不在 status 内**（serve 不暴露，
 * 见 ServeHistoryMessage 注释）——故 effort 控件用自由文本输入，无法回读。
 */
export interface ServeStatus {
  label: string
  running: boolean
  /** Plan Mode 开关（"执行方式"控件绑定）。 */
  plan: boolean
  autoApproveTools: boolean
  bypass: boolean
  /** 工具审批模式（"权限模式"控件绑定，三档）。 */
  toolApprovalMode: ToolApprovalMode
  goal?: string
  goalStatus?: string
  /** 会话目录（注意：serve 此字段实为 SessionDir 非工作目录）。 */
  cwd?: string
  used?: number
  window?: number
  cacheHit?: number
  cacheMiss?: number
  [k: string]: unknown
}

/** serve history 的工具调用项（GET /history，serve.go:838-845）。
 *  注意字段名是 **arguments**（非 args），且**无 output**——工具结果由独立的
 *  role=tool 消息携带 toolCallId 配对回填（historyToChatMessages 处理）。 */
export interface ServeHistoryToolCall {
  id: string
  name: string
  /** 调用参数（映射到 ToolCallEntry.args）。 */
  arguments?: string
}

/**
 * serve 历史消息条目（GET /history，serve.go:838-884）。
 *
 * role 可能是：`user`/`assistant`/`tool`/`notice`。tool 角色是工具结果（靠
 * toolCallId 配对到 assistant 的 toolCalls）；notice 是 steer 文本（跳过）。
 * historyToChatMessages 负责转 ChatMessage。
 */
export interface ServeHistoryMessage {
  role: string
  content: string
  reasoning?: string
  toolCalls?: ServeHistoryToolCall[]
  /** tool 角色消息携带，配对到对应 toolCall.id。 */
  toolCallId?: string
  toolName?: string
}
