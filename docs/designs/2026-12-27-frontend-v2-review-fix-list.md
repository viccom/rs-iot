# frontend-v2 深度审查 BUG 跟踪修复单

> **状态**：implemented（RV-01–RV-40 全部修复并复验，2026-12-27）
> **日期**：2026-12-27
> **实施**：2026-12-27 frontend-v2 批量修复（行为修复 RV-01–RV-40；架构拆分类建议另行排期）；真实后端 Chromium 逐页复验 + SPA 缓存/定时器/剪贴板探针
> **代码**：`frontend-v2/src/`（仅前端与 e2e/文档，不改后端 `src/`、`crates/`）
> **测试**：Vitest 228 用例（36 文件）+ Playwright 82 用例 + `vue-tsc --noEmit` + `vite build` 全绿；live probe 0 console/page error/HTTP≥400；实例详情开关后 active interval 1→2→1；SPA 返回总览（5s TTL）与配置页（system store 30s TTL）零重复请求
> **遗留**：无阻塞项；超大视图组件拆分、ESLint 门禁等架构/工具改进按 §范围 另行排期
> **任务前缀**：AUV2-RV
> **关联**：[实现计划](2026-12-26-admin-ui-v2-implementation-plan.md) §11.1

## 范围

对 `frontend-v2` 的四个维度深度审查（功能逻辑、异常处理、性能流畅性、分层耦合）产出的缺陷清单。本轮逐项修复并复验；架构拆分建议类（超大视图组件拆分、ESLint 门禁）作为代码质量优化另行排期，不混入行为修复。

## 修复单（状态：⬜ 待修 / 🔧 进行中 / ✅ 已修）

### P0 — 主路径必失败

| ID | 状态 | 缺陷 | 位置 | 修复要点 |
|---|---|---|---|---|
| RV-01 | ✅ | `POST /devmodel/clone` 请求体与后端 `CloneReq{source_model_id,new_model_id}` 不符，模型页/市场「复刻为本地」必 422 | `api/models.ts:20` `stores/models.ts:80` `MarketView.vue` `api/market.ts:38` | 改发 `{source_model_id,new_model_id}`；去重 cloneModel；e2e 断言真实契约 |
| RV-02 | ✅ | 外部集成保存配置把脱敏响应的 `*_configured` 键回传，后端未知键 400 | `IntegrationsView.vue:219,257,259` `lib/integrationsModel.ts:45` | 按 manifest schema+secrets+clear_* 白名单构造提交体；表单/回填过滤 `*_configured` |

### P1 — 功能/数据/安全主缺陷

| ID | 状态 | 缺陷 | 位置 | 修复要点 |
|---|---|---|---|---|
| RV-03 | ✅ | 写命令只发 `address`：OPC UA 需 `tag`（忽略 address），参数化 Modbus/S7 模板解析失败 | `stores/data.ts:91` `ControlView.vue:190` `controlModel.ts:27` | 写命令改发 `{tag, value}`；预览/测试同步 |
| RV-04 | ✅ | 空写入值 `Number('')→0` 会向设备写 0；非数字校验不一致 | `ControlView.vue:79` `DeviceDrawer.vue:130` | `parseWriteValue` 统一：空/非法拦截、布尔/数值/字符串按类型校验并给出错误 |
| RV-05 | ✅ | 外部插件实例保存清空 `devices`，表单不能绑定设备 | `InstanceFormDrawer.vue:133,303,471` | `isCollectLike` 纳入 external；外部角色可绑定已有设备 |
| RV-06 | ✅ | 新建实例输入已存在 ID 静默覆盖旧实例（并轮换外部 token） | `InstanceFormDrawer.vue:324` | 表单传入已有实例 ID 列表，create 模式重复即拦截 |
| RV-07 | ✅ | 401 跳转把 API 路径当 redirect，重登录后 404 | `main.ts:15` `LoginView.vue:31` | 用 `router.currentRoute.value.fullPath`；已在 /login 不重复跳 |
| RV-08 | ✅ | `localStorage` 在 auth/theme/session 未统一保护，隐私模式/配额异常可致启动或登录失败 | `stores/auth.ts` `lib/theme.ts` `lib/session.ts` `api/http.ts` `router.ts` | 新增 `lib/storage.ts` safeGet/Set/Remove 并全量替换 |
| RV-09 | ✅ | HTTP 超时只覆盖响应头，`res.text()/blob()` 在计时器清除后读取；body 读取异常未归一化 | `api/http.ts:184-188,250-254,270` | 把读体纳入计时与 try/catch，统一 ApiError |
| RV-10 | ✅ | 异步陈旧响应竞态：脚本 open 保存串写、loadDevice/ControlView/History/日志/统计串台 | `stores/scripts.ts` `stores/data.ts` `ScriptsView.vue` `ControlView.vue` `InstanceDetailDrawer.vue` `SyslogsView.vue` | 各异步操作加序号/请求归属校验，丢弃过期响应 |
| RV-11 | ✅ | 实例详情抽屉 1Hz 定时器关闭后不停止（不可达 stopClock） | `InstanceDetailDrawer.vue:216-236` | 修正关闭分支；实测打开/关闭后 interval 数不增长 |
| RV-12 | ✅ | 设备抽屉/脚本编辑/历史等加载失败未捕获或误报无数据 | `DeviceDrawer.vue:104` `ScriptsView.vue:127` `HistoryPanel.vue` `DeviceDrawer.vue:153` | 加错误捕获与可见错误提示；区分失败与空数据 |

### P2 / P3 — 正确性、健壮性、性能

| ID | 状态 | 缺陷 | 位置 | 修复要点 |
|---|---|---|---|---|
| RV-13 | ✅ | 弱 JWT 警示恒真（`/config` 已脱敏为 `***`） | `ConfigView.vue:28` `lib/configModel.ts:95,141` | 掩码值不参与弱密钥判定 |
| RV-14 | ✅ | 市场同步结果类型错误（install `[object Object]`、pull 数组当数量）；目录响应缺字段崩溃 | `stores/market.ts:29,43,57,63` `api/market.ts` `MarketView.vue:226,238` | 按真实响应类型映射（SyncChange 对象/数组长度）；响应归一化 items/roles/category |
| RV-15 | ✅ | 历史 raw `limit=10000` 取最旧点无截断提示；切设备不清 vars/统计/结果；查询失败仍写成功；统计与 batch 串行 | `HistoryPanel.vue:64-180` `stores/data.ts` | 截断警告；切设备清理状态；失败不报成功；统计并行查询 |
| RV-16 | ✅ | 告警 SSE fire 不累加 count；总览/告警列表截断（50/200）且计数基于截断集 | `lib/alarmsModel.ts:106` `api/overview.ts:78` `AlarmsView.vue:41` | fire 已有行 count+1；limit 提升并说明 |
| RV-17 | ✅ | 托管包角色筛选按 `,` 拆但数据以 ` / ` 连接 | `lib/scriptsModel.ts:126` `ScriptsView.vue:256,264` | PackageRow 保留 roleList，筛选/chip 用数组 |
| RV-18 | ✅ | 模型死区清空发 `""` 非法；`openEdit` 无 model_id 兜底；`guessDataType` 负数区间缺 i32；批量登记 devid 允许 `.` | `ModelFormDrawer.vue:142` `ModelsView.vue:64` `lib/discoveryModel.ts:34` `lib/modelsModel.ts:200` | 归一 deadband→null；兜底查找；补 i32；devid 正则与后端一致 |
| RV-19 | ✅ | 批量升级弹窗不重置 upDevids；若干提交按钮缺 busy 防重；ADOPT 新模型失败留孤儿模型；FileReader 无 onerror；token 关闭后保留 | `ModelsView.vue` `ScriptsView.vue` `MarketView.vue` `DiscoveryPanel.vue` `ConfigView.vue` `InstancesView.vue:60` | 重置状态；busy + Modal busy；失败回滚删除孤儿模型；关闭清 token/错误处理 |
| RV-20 | ✅ | caps store 首次失败永久不重试；checkToken 无超时 | `stores/caps.ts:13` `api/system.ts:24` | 成功才置 loaded + in-flight 去重；checkToken 5s abort |
| RV-21 | ✅ | 脱敏键名黑名单不全（pass/pwd/private_key/credential/jwt/signing 等） | `lib/configModel.ts:4` | 扩展为边界匹配的敏感键规则并补测试 |
| RV-22 | ✅ | 系统日志 CSV 公式注入；历史/日志导出转义 | `SyslogsView.vue:86` | `csvCell` 统一转义 + 公式前缀防护 |
| RV-23 | ✅ | 导入包无 8MiB 校验且默认 15s 超时 | `ScriptsView.vue:412` `api/scripts.ts:132` | 客户端大小拦截；上传 120s 超时 |
| RV-24 | ✅ | Modal busy 时仍可取消/Esc 关闭；集成 SSE 每帧重拉+刷 toast | `Modal.vue:29,38` `IntegrationsView.vue:357` | busy 禁取消；SSE 刷新去抖 + toast 去重 |
| RV-25 | ✅ | SSE 帧 null/异常会中断监听器；无全局错误兜底 | `lib/realtime.ts:110` `InstanceDetailDrawer.vue:76` `ControlView.vue:93` `main.ts` | 句柄判空 + bus try/catch；注册 errorHandler/unhandledrejection |
| RV-26 | ✅ | 下载文件名 `decodeURIComponent` 抛错、立即 revoke | `api/http.ts:273,281` | try/catch 回退；延迟 revoke |
| RV-27 | ✅ | Toast 定时器未清理（多视图复制）；DeviceDrawer flash 定时器 | 11 个视图/PublishDrawer/DeviceDrawer | 统一 `useToast` composable（onScopeDispose 清理）；flash 清理 |
| RV-28 | ✅ | 脚本编辑器：初始 readonly 失效；readonly 切换销毁重建；每键双次全文 toString；使用不存在的 CSS 变量致深色低对比 | `ScriptEditor.vue` `ScriptsView.vue:110` | Compartment 切换；readonly 初始生效；lastEmitted 去重；`--iot-*` 令牌 + 自定义高亮；roleHint 去抖 |
| RV-29 | ✅ | 系统日志 SSE 每帧 500 行全量拷贝 + index key 重绘 | `stores/syslogs.ts:19` `SyslogsView.vue:128` | shallowRef + 稳定 seq key + 帧批处理（rAF/80ms） |
| RV-30 | ✅ | 热路径重复计算：ControlView 预览依赖 cells；DataView ownerInstOf 三次线性；DeviceGrid 每次渲染算 helper；History stats N+1 串行；scripts.save 串行 open/load | `ControlView.vue:68` `DataView.vue:56,70,83` `DeviceGrid.vue:26,33` `HistoryPanel.vue:164` `stores/scripts.ts:70` | 预览仅依赖目标值/类型；ownerMap 一次构建；DeviceGrid rows computed；并行请求 |
| RV-31 | ✅ | 视图/配置重复请求：AppShell 与 ConfigView 各拉 config/sysinfo；视图切换无缓存全量重拉；api 函数重复定义 | `AppShell.vue` `ConfigView.vue` `api/*.ts` `stores/*` | 新增 system store 共享 config/sysinfo；各 store load 短 TTL（刷新/变更强制）；合并重复 API 包装 |
| RV-32 | ✅ | 测试/工具缺口：pluginSchemas 30% 且注释引用不存在的 schema-values.test.ts；devmeta/router 低覆盖；e2e mock 固化错误契约 | `lib/pluginSchemas.ts:5` `e2e/*` | 补 schema 自检/devmeta/router 用例；修正并补真实契约断言 |

| RV-33 | ✅ | 集成「复制」在剪贴板不可用/被拒时仍提示已复制 | `IntegrationsView.vue` | `copyText` 仅在 `writeText` resolve 后提示成功；无 API/拒绝给失败 toast，live 无剪贴板权限探针验证 |
| RV-34 | ✅ | DeviceGrid 卡片 `<button>` 内嵌 `<div>` 非法 HTML（交互/无障碍异常） | `DeviceGrid.vue` | 外层改 `div role=button tabindex=0`，补 Enter/Space 键盘触发；卡片行由 computed 预生成 |
| RV-35 | ✅ | 总览接口异常形状（null/非数组）导致 computed 崩溃 | `api/overview.ts` | `fetchOverview` 对 sys/roster/alarms/summary.devices/staleness_secs/packages 全量归一化默认值 |
| RV-36 | ✅ | 市场页 `store.loading` 合并两市场 loading，切 Tab/刷新显示错误骨架 | `MarketView.vue` | 骨架按 Tab 使用 `scriptLoading`/`modelLoading` 且仅首屏无数据时显示 |
| RV-37 | ✅ | 配置页密钥删除无防重；导出 ObjectURL 立即 revoke | `ConfigView.vue` | 删除加 `secDeleting` + Modal busy；导出延迟 1s revoke；保存后 reloadSecrets 内部捕获不反转成功提示 |
| RV-38 | ✅ | `defaultParams` 把非数值默认参数（如 `auto`）静默转 0 | `lib/instancesModel.ts` `InstanceFormDrawer.vue` | 新增 `ParamMap`；非数值字符串默认原样保留并渲染文本输入；expandBatch 对非数值步长参数不改写；补单测 |
| RV-39 | ✅ | Modal busy 时仍可取消/Esc 关闭，提交中弹窗可被绕过 | `components/ui/Modal.vue` | busy 时确认/取消均 disabled，Esc 不触发 cancel；补单测 |
| RV-40 | ✅ | 集成详情/日志加载竞态：失败留空抽屉、切 Tab 旧日志串台 | `IntegrationsView.vue` | detailSeq/logsSeq 序号守卫 + `detailError` 可见错误与重试；openDetail 先清空旧详情；SSE 刷新 250ms 去抖 + 1s toast 去重 |

## 复验

- 门禁：`npx vitest run` / `npx vue-tsc --noEmit` / `npm run build` / `npx playwright test` / `python3 scripts/check_docs.py`
- 真实后端：Chromium 逐页与交互复验（含复刻/保存配置/写命令 payload 只读验证、SSE/定时器探针）
