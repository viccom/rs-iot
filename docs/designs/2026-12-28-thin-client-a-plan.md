# 薄客户端 A（Tauri 壳）设计计划：通用桌面编排 + 托管 rs-iot 生态程序

> **复盘**：Windows 真机交付 4 轮反馈的坑与根因见 `rsiot-desktop/docs/2026-12-29-windows-delivery-postmortem.md`
> （跨站双 origin、复用旧产物无门禁、真机断言长期未做；已加 verify-package-shape/SIMULATOR_FEATURES 门禁）。
> **状态**：partially-implemented（T1–T8 代码与 Linux 真实栈联调已落地，D6/D9 裁决已补齐；Windows 真机断言待做）
> **日期**：2026-12-28
> **实施**：2026-12-29 TCA-T4/T5（前端外置化 + dist 复制重定 + webapp-host 反代/静态修正；`rsiot-web` 可选 `dist`/`RSIOT_WEB_DIST`）、TCA-T2/T6/T7/T8（首启配置与口令轮换、CLI 契约、单窗口壳、打包脚本 + 真实栈联调）、D6 profile 切换 + D9 catalog 补齐；详见 §九
> **任务前缀**：TCA
> **代码**：新仓 `rsiot-desktop/`（`core/`+`cli/`+`src-tauri/`+`webapp-host/`+`packaging/`）——**独立新仓，不依赖 simulator-v2 仓**（内核 vendored 复制）
> **测试**：`core/tests/`（生命周期/配置生成/原子状态/PID 归属/服务目录）、`webapp-host/tests/`（静态+反代）、真机 UIA 断言集（§六）
> **遗留**：§8 核心首启安全（外周阻塞，本计划做客户端侧缓解）；B 阶段（本地 AI 助手）另立
> **决策**：[产品形态规划](2026-12-28-product-distribution-forms.md) §4.1/§6（薄客户端 A）· 内核范本 `simulator-v2/apps/desktop-console`（`MIT OR Apache-2.0`，vendored 复制见 D7）
> **规范**：tauri-thin-client 技能（七条铁律 + 真机断言集，本机 `~/.agents/skills/tauri-thin-client/SKILL.md`）

**Goal:** 交付独立新仓 `rsiot-desktop`：Tauri 2 桌面壳 + `rsiotctl` CLI（共用 vendored 编排内核）+ **单口同源 Web 宿主 `webapp-host`**（替代 rsiot-web，在桌面内托管三套**外置**前端——管理台 / HMI / 仿真器控制台——并反代各自 API），以 iframe 外壳壳实现三系统**丝滑切换**；服务以**通用目录**托管 rs-iot 核心、simulator 等程序，AI Agent 预留。前端外置 ⇒ 桌面版改前端不必重编 Rust。

**Architecture:** 桌面内只跑一个对用户可见的 origin（`webapp-host` 单口）：`/`（管理台）、`/hmi/`（HMI）前缀静态 + SPA fallback；`/api/rsiot/*`、`/api/gw/login` 反代到 rs-iot 核心；`/api/sim/*` 反代到 simulator；`/api/agent/*` 预留。三套前端 dist **外置**（不嵌进各自 Rust），桌面仓各复制一份做定制（重定 base + 统一外壳导航 + 后续 AI 浮层）。外壳页 `shell` 用顶部导航 + iframe 在单窗口内切换三系统（同源 ⇒ 登录 cookie / SSE / 前进后退贯通）。编排内核（生命周期/健康/状态/PID/日志 tail/首启配置）vendored 复制自 `simulator-v2/apps/desktop-console/core`（业务零耦合，见 C-1），壳只调内核。

**Tech Stack:** Tauri 2（`tauri =2.13.1` / `tauri-build =2.8.1` / single-instance `2.5.5` / window-state `2.5.1`，精确 pin）+ Rust 1.100 + serde/toml/sysinfo；`webapp-host` 用 axum + reqwest；Windows `cargo xwin` 交叉编译，Linux Docker 构建（D126 模式）；便携包 `bundle.active=false`。

---

## 一、裁决表（本文档即裁决；实施前用户可否决单条）

| # | 裁决 | 理由 |
|---|---|---|
| D1 | **独立新仓** `~/iot-git/rsiot-desktop`（不入 rs-iot 主仓、不进任何 workspace）；建立后按工作区规则登记 `~/iot-git/AGENTS.md` 仓库地图 | 客户端产物不混入 rs-iot 分发（PDF §6）；主仓 CI/门禁不受 Tauri 依赖影响 |
| D2 | 默认端口（避开 warden 的 20000/20020）：核心 REST **21000**、lux RESP **21001**、**单口 Web 宿主 21010**（三系统同源入口）、simulator REST **21030**；占用且现有服务健康 → **附着**，否则 fail-fast 列 PID | 与 warden 不打架；同源单口是丝滑切换的前提 |
| D3 | `close_behavior` 默认 **keep**（关窗不停服务），可配 `stop`；UI 底部小字常显当前行为 | 服务由内核托管有 PID 归属；用户常要「关壳不关采集」 |
| D4 | 数据/状态目录默认 **per-user**（Windows `%LOCALAPPDATA%\rsiot-desktop`，Linux `~/.local/share/rsiot-desktop`）；包根存在 `portable.marker` 则用 `./data`（便携模式） | Program Files 不可写；便携优先用户可显式打标记 |
| D5 | 首启由 launcher 生成：**强随机 `jwt_secret`**（CSPRNG 32B hex）+ **随机 admin 初始密码**（展示+复制，提示首登修改，勾选后凭据文件自删）；核心默认弱密钥/`admin/admin` **不经 A 分发** | 核心 §8 未做前，A 不把弱默认值带给用户；§8 落地后此逻辑简化 |
| D6 | `profile = local \| remote`：local 起本地核心链；remote **不起本地核心**，rs-iot-web 指远程核心（`rsiot_base`），切换后重启 rs-iot-web | PDF §6「本地/远端核心切换」；A 一半价值在远程操作站 |
| D7 | **内核 vendored 复制**（不依赖 simulator-v2 仓）：把 `desktop-console-core` 全量复制进 `rsiot-desktop/core/`，加 `NOTICE.md` 署名来源（D120/D121/D126）+ 保留原文件头；复制后按 §四 通用化扩展 | 用户裁决「不依赖 simulator-v2 仓库、完全复制」；独立演进，无双份路径耦合 |
| D8 | **桌面内以自带单口宿主 `webapp-host` 替代 `rsiot-web`**：托管三套外置 dist（`/` 管理台、`/hmi/` HMI、`/sim/` 仿真器）+ 反代（`/api/rsiot`→核心、`/api/gw/login`→核心登录、`/api/sim`→simulator、`/api/agent`→预留）；`/api/rsiot`+`/api/gw/login` 契约与 rsiot-web 同形。rs-iot 仓的 rsiot-web 仍保留（非桌面部署用） | 少一个进程、单 origin、登录/SSE 贯通；rs-iot 侧零改动 |
| D9 | **服务目录（catalog）**：`[[services]]` 声明任意程序（rs-iot/webapp-host/simulator/未来 agent 同构），`[catalog]` 段给内置模板 + `enabled` | 托管对象是数据不是代码；新增程序=加一段配置 |
| D10 | 各被托管二进制**不由 A 构建**：包根 `bin/` 从各仓库产物复制（`rs-iot`、`simulator`、`webapp-host` 由本仓构建）；三套前端 dist 由各仓产出后复制到 `web/` 并由本仓定制重打包；启动前校验存在 | 单一权威构建；A 只管编排与前端定制 |
| D11 | 健康口径：核心 `tcp://127.0.0.1:21000`、宿主 `http://127.0.0.1:21010/`（管理台）、`…/hmi/`、`…/sim/`、simulator `http://127.0.0.1:21030/`；**各入口就绪即解禁**（提前解禁，不等整链收尾） | tauri-thin-client 铁律 3 |
| D12 | 运行期不做 AI/MCP 编排（属 B）；但 A 生成的核心配置不阻碍 `rs-iot mcp`（端口/凭据就绪），AI Agent 作为**普通服务条目**预留 | 形态分离；B = A + 本地 AI |
| D13 | 构建：Windows `cargo xwin --target x86_64-pc-windows-msvc`；Linux Docker（D126 模式）；**真机验收仅 Windows**（§六），Linux 未验条目显式列出 | 与范本同路径，本机事实（无 GTK/WebKit，有 Docker） |
| D14 | 托管面分层：**核心链**（rs-iot + webapp-host，常在）与**可选程序**（simulator、未来 agent）分离 | 测试/验证场景多样；按需启停 |
| D15 | **前端外置**：三套前端 dist 不嵌进各自 Rust（桌面包外置、可热改）；`rs-iot` 与 `simulator` 增加**可选外置目录/仅 API 模式**（不配则维持内嵌，各自仓独立行为不变）；桌面仓各复制一份做定制 | 「改前端不重编 Rust」；单一 origin 需按前缀重定 base，只能在自己的副本里做 |
| D16 | **切换 = iframe 宿主壳**：外壳页 `shell/index.html` 顶部导航 + 单 iframe 在 `/`↔`/hmi/`↔`/sim/` 间切换；AI 浮层（后期）在壳层按当前 iframe 路由感知 | 三套 app 原样复用、升级只同步 dist；同源 iframe 共享 cookie/SSE |

## 二、代码事实（逐项核对，2026-12-28）

| # | 事实 | 证据 | 对本计划的约束 |
|---|---|---|---|
| C-1 | 内核与业务零耦合：`desktop-console-core` 1849 行内 **0 处**业务词（opcua/modbus/iec/lua/plant）；服务/入口全靠 `console.toml` 声明；独立 crate（`MIT OR Apache-2.0`，workspace `exclude`，仅 serde/toml/sysinfo/windows-sys）；CLI 仅 7 行调 `run_cli` | `simulator-v2/apps/desktop-console/core/src/lib.rs`（`start_services:1044`、`stop_services:1176`、`run_cli:1326`、`resolve_config_path:291`）、`core/src/bin/consolectl.rs` | 通用资产，vendored 复制即用（D7）；扩展为通用目录（D9） |
| C-2 | 壳零进程管理：command 全 `async fn`+`spawn_blocking`；单实例最先注册；所有入口共用 `web` 窗口（`navigate`）；关窗停服务拦 `CloseRequested{api}`+`AtomicBool`；`auto_start`/`auto_open` 接通 | `.../src-tauri/src/lib.rs`（340 行；`:154-247`/`:263-296`/`:305-339`） | 壳结构照抄，改文案与入口 |
| C-3 | Tauri 精确 pin + 便携包：`=2.13.1`/`=2.8.1`/`=2.5.5`/`=2.5.1`；`bundle.active=false`；CSP `default-src 'self'; connect-src 'self' ipc: http://ipc.localhost` | `.../src-tauri/Cargo.toml`、`tauri.conf.json` | 版本照抄；新窗 label 进 capabilities |
| C-4 | 核心默认值：`api_port=8790`、`api_bind_host="0.0.0.0"`、弱 `jwt_secret`、`lux.port=6390`、`log.dir="./logs"`、`mqtt.host="localhost"` | `src/config.rs:53-59,177-181,206-216,879-888` | launcher 生成覆盖配置（D5）：强 secret、绑 127.0.0.1、21000/21001、`mqtt.host=""`、`log.dir` 指向数据目录 |
| C-5 | 核心首启幂等建 `admin/admin`；弱 JWT 仅 ERROR 不拒绝 | `src/db/identity.rs:26-37`、`src/lib.rs:251-257` | A 侧缓解（D5）；§8 是外周阻塞（遗留） |
| C-6 | rsiot-web：`listen`/`rsiot_base`，env `RSIOT_WEB_LISTEN`/`RSIOT_WEB_RSIOT_BASE`；`validate_base` 拒非 http(s)/尾斜杠；路由 `/api/gw/login` 登录转发 + `/api/rsiot/*` 反代 + 其余静态 SPA fallback | `crates/rsiot-web/src/lib.rs:25-56,99-109,135-156` | profile 切换=改配置/环境后重启 web；**web 不托管 `/hmi`**（催生 D8 宿主） |
| C-7 | 管理台契约：dist 固化 `/api/rsiot/api/v1` + `/api/gw/login`，rsiot-web 反代 + 同源 SPA | `frontend-v2/vite.config.ts:19`、`src/api/http.ts:130-151` | 壳内 WebView 直开本地 http，无 CORS/混合内容 |
| C-8 | `hmi-studio-v2` 生产 dist：`base='/hmi/'`，构建期 `VITE_API_BASE=/api/rsiot`、`VITE_LOGIN_PATH=/api/gw/login`；index.html 资源引用 `/hmi/assets/*` | `hmi-studio-v2/vite.config.ts:34`、`scripts/build.mjs`、`dist/index.html` | 需**前缀 `/hmi` 的静态宿主 + `/api` 反代**（D8）；旧 `/hmi` 由已下线 gateway 托管 |
| C-9 | `simulator-v2`：`simulator run <plant.yaml>`；REST 由 plant.yaml `rest.bind`（示例 `127.0.0.1:28080`，`enable_web` 自带控制台）；`demo-host`（`--bind --sim --hmi-dir --seed-dir`）是演示用组合宿主 | `simulator-v2/crates/simulator/src/main.rs:18`、`examples/plant-demo.yaml:20-23`、simulator-v2 的 `demo-host`（`--bind --sim --hmi-dir --seed-dir`） | 仿真器=单进程+plant 端口；托管即加一个服务条目（D9/D14） |
| C-10 | 构建环境：`cargo xwin 0.23.1` + `x86_64-pc-windows-msvc` 已装；无 GTK/WebKit（原生 Linux Tauri 编不过）；有 Docker 29.8 | 实测（2026-12-28） | D13：Windows 交叉编 + Linux Docker；真机验收仅 Windows |
| C-11 | `simulator-v2` workspace `exclude = ["apps/desktop-console"]`；内核测试覆盖启动顺序/健康门/强杀/锁（新实例拒绝+死进程回收）/只读目录 fail-fast/UTF-8 日志边界/原子状态写/PID 复用防误杀 | `simulator-v2/Cargo.toml:3`、`apps/desktop-console/core/tests/cli_lifecycle.rs` | 复制即继承这批测试（D7），只需增量补 rs-iot 用例 |
| C-12 | warden 已托管本路径实例占用 20000/20020；内部镜像 `git.metme.top` 2026-12-28 返回 HTTP 500（写路径不可用） | `warden/config/services.toml`、实测 curl | A 默认端口避开 20000/20020（D2）；镜像恢复前新仓先推 GitHub |

## 三、目录布局（新仓 `rsiot-desktop`）

```
rsiot-desktop/
├── NOTICE.md                    # 内核来源署名（desktop-console-core D120/D121/D126）
├── core/                        # 编排内核（vendored 复制 + 通用目录/首启/profile）
│   ├── src/lib.rs
│   ├── src/catalog.rs           # 拟建：服务模板（rsiot/host/simulator/agent）
│   ├── src/first_run.rs         # 拟建：jwt_secret/admin 密码 + toml 渲染
│   ├── src/bin/rsiotctl.rs      # CLI：status|start|stop|snapshot|doctor
│   └── tests/
├── webapp-host/                 # 单口同源 Web 宿主（axum；替代 rsiot-web）
│   ├── src/main.rs              # 静态前缀 + SPA + 反代（多挂载点）
│   ├── assets/shell/            # 拟建：外壳页（顶部导航 + iframe + AI 浮层挂点）
│   └── tests/
├── web/                         # 外置前端（复制各仓 dist + 定制重打包）
│   ├── admin/  hmi/  sim/       # 管理台 / HMI / 仿真器控制台
├── src-tauri/                   # 壳
├── packaging/
└── docs/
```

运行包（便携 zip）：

```
rsiot-desktop.exe            # 壳（包根）
rsiotctl.exe                 # CLI 兜底
webapp-host.exe              # 单口同源宿主（含外壳页）
console.toml                 # 唯一配置
bin/rs-iot.exe  simulator.exe        # 各仓库构建产物（D10）
web/admin/  web/hmi/  web/sim/       # 外置前端 dist（定制重打包）
models/ scripts/             # 3D 资产 / 仿真脚本
portable.marker              # 存在 → 数据落 ./data（D4）
data/  logs/                 # 首启生成
```

## 四、通用化扩展（core 差异层）

1. **单口同源宿主（D8/D15/D16，桌面核心差异）**：`webapp-host` 监听 `127.0.0.1:21010`，路由：
   - `/` 及未命中 → `web/admin`（管理台，SPA fallback）；`/api/rsiot/*`、`/api/gw/login` → 反代核心 `21000`（契约与 rsiot-web 同形）；
   - `/hmi/*` → `web/hmi`（资源本就 `/hmi/assets|models`，无改动）；`/api/agent/*` → 预留（反代 reasonix/桥）；
   - `/sim/*` → `web/sim`（仿真器控制台副本，资源与 API 前缀已重定为 `/sim/assets`、`/api/sim`）；`/api/sim/*` → 反代 simulator `21030`；
   - `/*` → `assets/shell`（外壳页：顶部导航 + 单 iframe 切 `/`↔`/hmi/`↔`/sim/` + AI 浮层挂点）。
   - 反代/静态口径照 rsiot-web `proxy.rs`/`static_assets.rs`（SSE 裸字节透传、hop-by-hop 摘头、路径穿越拒绝、ETag/304、方法限制）。
2. **服务目录（D9/D14）**：`[catalog.<name>]` 模板 + `[[services]]` 实例：`rsiot`（`bin/rs-iot run --config <data>/rs-iot.toml`，健康 `tcp://127.0.0.1:21000`）、`host`（`webapp-host --config <data>/host.toml`，健康 `http://127.0.0.1:21010/`，`depends_on=[rsiot]`）、`simulator`（`bin/simulator run plant.demo.yaml`，健康 `http://127.0.0.1:21030/`，可选）、`agent`（预留）。
3. **首启配置生成**（T2）：生成核心 `rs-iot.toml`（强 secret、绑 loopback、21000/21001、`mqtt.host=""`）+ 宿主 `host.toml`（挂载点/反代目标）；admin 随机初始密码写 `credentials.json`（0600），首启展示+复制+自删。
4. **profile（D6）**：`[profile.local|remote]` 各含 `rsiot_base`；remote 下核心 `skipped`，宿主 `/api/rsiot` 反代指向远端核心。
5. **前端外置与定制（D15）**：管理台重定 `base` 后重打包（前缀策略见实施注）；HMI dist 原样（`/hmi/`）；仿真器控制台副本把 `/assets`→`/sim/assets`、`/api/v1`→`/api/sim`。三者 dist 均**外置**，改前端只重打包 dist，不重编任何 Rust。
6. **进程语义照抄参考内核**：stdout/stderr 落文件、`CREATE_NO_WINDOW`、`try_wait` 轮询、terminate 后验死、状态原子写、PID 按路径归属、日志 tail `from_utf8_lossy`。

## 五、任务表（TDD；每任务先失败测试后实现）

### TCA-T1 内核 vendored 复制 + 服务目录（P1）

**测试**：`core/tests/config_schema.rs` — 解析 `console.toml`：`rsiot`→`host`→`simulator`(可选) 拓扑、`[catalog]` 模板与 `enabled`、`[profile]`、未知键 fail-fast。
**实现**：复制 core（D7）+ 目录模块 `catalog`（拟建）+ `NOTICE.md`；`profile`。
**验收**：`cargo test -p rsiot-desktop-core` 绿；`rsiotctl snapshot --json` 满足 UI。

### TCA-T2 首启配置生成 + 凭据（P1，TDD 重点）

**测试**：`core/tests/first_run.rs` — 生成 `rs-iot.toml`+`host.toml`；`jwt_secret` 32B hex ≠ 核心弱常量；admin 密码 ≥16 无歧义；幂等；`portable.marker` 切 `./data`；无写权限明确报错；toml 值与默认逐项断言（含 `mqtt.host=""`）。
**实现**：`first_run` 模块（拟建；`OsRng`；手写 TOML + 回读校验）。

### TCA-T3 单口同源宿主 webapp-host（P1，桌面核心）

**测试**：`webapp-host/tests/` — ① `/` 返管理台 index、`/assets/admin-*` 命中、SPA fallback，`/api/rsiot/*`+`/api/gw/login` 反代透传（含 SSE 裸流）；② `/hmi/` 返 hmi index、`/hmi/assets|models/*` 命中；③ `/sim/` 返仿真器 index、`/sim/assets/*` 命中、`/api/sim/*` 反代；④ 外壳页 `/__shell` 含导航 + iframe；⑤路径穿越拒绝 / 方法限制 405 / ETag 304。
**实现**：axum 多挂载点静态 + 反代；外壳页 `assets/shell/index.html`（顶部导航 + iframe）。
**验收**：手动 `curl` 三入口 + 反代全 200；iframe 同源切换可用。

### TCA-T4 前端外置改造（P1）

**测试/验收**：`rs-iot` 加可选 `frontend_dist`（配置目录则文件系统 serve，否则内嵌）；`simulator` 控制台可选外置目录；桌面仓复制三 dist 并重定前缀（管理台 base、仿真器 `/sim`+`/api/sim`），断言 `/`、`/hmi/`、`/sim/` 各自资源与 API 全通。
**实现**：rs-iot/simulator 各加"可选外置、缺省内嵌"（最小改动、不破坏独立运行）；桌面仓前端定制与重打包脚本。
**验收**：改前端 dist 后无需重编 Rust 即生效。

### TCA-T5 rs-iot 核心外置化补丁（P1）

**测试**：核心加 `frontend_dist`（或 `--static-dir`）可选配置；给定时文件系统 serve + SPA fallback，否则维持内嵌；`tests/` 断言两态。
**实现**：核心静态服务模块（现有内嵌路径加可选外置分支；不配=现状）。
**验收**：桌面宿主可读外置 dist；rs-iot 仓内默认行为不变。

### TCA-T6 CLI（P1）

**测试**：`core/tests/cli.rs` — `status --json`/`start [id]`/`stop`/`doctor`；退出码契约（0/2/3）。

### TCA-T7 Tauri 壳（P2）

**测试**：Linux Docker 构建通过；`cargo xwin` Windows 构建通过；**10 次开/关 web 窗口 spike**（记录 tauri/wry 版本）。
**实现**：照 C-2；commands 全 `async fn`+`spawn_blocking`；单锁互斥；单 `web` 窗口（内容即宿主外壳页，切换在 iframe 内，不新建 Tauri 窗口）；`CloseRequested`+`AtomicBool`；`auto_start`/`auto_open` 接通；capabilities 列全 label；CSP 放行同源 iframe（`frame-src 'self'`）。
**验收**：自动 start → 宿主就绪自动弹；stop；close 两态实测。

### TCA-T8 rs-iot 生态真实联调 + 打包 + 真机（P3/P4）

**测试**：`core/tests/rsiot_stack.rs`（门控）— 起 `bin/rs-iot`+`webapp-host`+`simulator`（21000/21010/21030），断言 `/metrics` 200、管理台 200、`/hmi/` 200、`/sim/` 200、iframe 切换后核心数据同源可见、stop 无孤儿。
**打包**：`packaging/build-*.sh`（`cargo metadata` target、逐文件 sha、buildinfo）；便携 zip（壳 + rsiotctl + webapp-host + `bin/*` + `web/{admin,hmi,sim}` + `models` + `console.toml` + README）。
**真机**：§六断言集逐项跑（UIA），未验条目显式列出。

## 六、真机验收断言集（Windows；照 tauri-thin-client §4）

| 断言 | 方法 | 失败形态 |
|---|---|---|
| 页面已渲染 | 窗口 Descendants ≥ 8 + 特征文案 | 白屏 = Descendants=1 |
| 启动期不假死 | 循环 `IsHungAppWindow` 恒 false | 同步命令阻塞 |
| 冷启动端到端 | rsiotctl stop → 点「启动」→ 管理台按钮限时解禁并自动弹窗 | 管道假死永不解禁 |
| 重复点击守卫 | 任务中再点 → 即时 toast，无冻结 | 队列/重入 |
| 交付字节=测过字节 | 构建产物/包根/repo 预置 sha 一致 | 改源没重建 |
| 关窗行为 | keep：关壳服务存活；stop：× → 进程退出/端口释放/无孤儿 | 挂错事件 → 无窗僵尸 |
| 三系统丝滑切换 | 外壳顶栏切 管理台/HMI/仿真器 → 单 `web` 窗口内 iframe 切换、登录态与实时数据保持（不重登/不闪断） | 新开窗/重登 |
| 可选程序启停 | 只开核心链 → simulator 不启动；按需启动并解禁 `/sim/` | 全量强拉 |
| profile 切换 | remote 切换后管理台显示远端数据；切回 local 正常 | web 未重启 → 数据源错 |
| 首启凭据 | 首启展示随机密码且 credentials.json 0600；勾选已改密后自删 | 弱默认值泄漏 |

## 七、风险与缓解

| # | 风险 | 级别 | 对策 |
|---|---|---|---|
| R1 | §8 未做：核心弱 JWT/默认账号语义仍在（A 已避开默认值，但核心被直配仍弱） | 高 | D5 客户端侧强制；**对外发布阻塞**于核心 §8（遗留），A 先内部/测试 |
| R2 | Windows 真机差异（WebView2/Job Object/杀进程） | 中 | §六断言集 + Job Object 绑进程树（field-e2e Windows 先例） |
| R3 | 端口冲突/误附着 | 中 | D2 附着仅限健康端口语义；fail-fast 列 PID |
| R4 | Tauri 多窗/新窗生态分歧 | 中 | 单窗口 + spike 10 次；败则 iframe/浏览器退路 |
| R5 | vendored 内核后续与上游分叉 | 中 | NOTICE 记来源版本；上游改动按需 cherry-pick；通用能力优先回馈上游（若允许） |
| R6 | hmi dist 与其宿主端口/前缀漂移 | 中 | C-8 契约固化为测试（`/hmi/` + `/api/rsiot` + `/api/gw/login` 断言）；hmi 改动须同步 base |
| R7 | 内部镜像 `git.metme.top` 500（2026-12-28 实测） | 低 | 新仓先推 GitHub；镜像恢复后同步 |
| R8 | 杀软/SmartScreen 拦壳 | 中 | 签名（后续）；README 放行指引 |

## 八、非目标

- 不做 AI 助手/provider/聊天面（形态 5 = B）；**AI Agent 仅作为服务条目预留**（D12）。
- 不做核心进程内功能改动（§8 属核心侧另立）；A 只生成配置。
- 不复制各被托管程序的构建（rs-iot/rsiot-web/simulator 各有权威构建，A 只消费产物；D10）。
- 不做多站点聚合/告警报表（平台版范畴）。

## 九、实施记录（2026-12-29，TCA-T4/T5）

### T5 落点修正：外置化落在 `rsiot-web`，不是核心

`rs-iot` 核心在 2026-12-28 已去前端（见[产品形态规划](2026-12-28-product-distribution-forms.md)），`src/api/` 无静态路由——核心本身没有可外置的前端。T5「可选外置 dist、缺省内嵌」的实际落点是 `crates/rsiot-web`：

- `WebConfig` 新增 `dist`（TOML）/ `RSIOT_WEB_DIST`（env）；`validate_dist` 启动校验目录与 `index.html`。
- `crates/rsiot-web/src/static_assets.rs` 新增 `serve_dir(root, uri, method, headers)`：每次请求现读磁盘（改 dist 即生效），与内嵌分支共用 `/api/*` 404、GET/HEAD 405、SPA fallback、缺失资源 404、ETag/304、路径穿越拒绝口径。
- 行为不变：不配 `dist` 仍用 `rust-embed` 编译期内嵌 `frontend-v2/dist`。
- 测试：`crates/rsiot-web/tests/static_dist.rs`（内嵌/外置两态、热更新、ETag/304、穿越拒绝、`WebConfig::parse`/`validate_dist`）。

### T4 已实施

1. **simulator-v2 控制台可选外置**：`rest.console_dir`（可选，相对 plant 文件目录解析；schema/校验同步）。配置后 `/`、`/assets/{app.js,app.css,generation.js}` 从该目录现读（缺文件 404、不回落内嵌）；未配仍 `include_str!` 内嵌。测试：`simulator-v2/crates/simulator/tests/console_dir_e2e.rs`。
2. **rsiot-desktop 三套 dist 外置**：`rsiot-desktop/packaging/sync-web.sh`（幂等）复制 → `web/admin`（原样）、`web/hmi`（原样，base `/hmi/`、资源 `/hmi/assets|models`）、`web/sim`（`index.html` + `assets/{app.js,app.css,generation.js}`，重定 `/assets/`→`/sim/assets/`、`/api/v1/`→`/api/sim/`、`/simulator`→`/sim`）。
3. **webapp-host 反代/静态修正**：
   - `/api/rsiot/api/v1/...` → 核心 `/api/v1/...`（原实现误拼成 `/api/v1/api/v1/...`）；
   - `/api/sim/<rest>` → simulator `/api/v1/<rest>`；`/api/gw/login` → `/api/v1/user/login`；
   - 未知 `/api/*` 404；路径段边界（`/hmix` 不命中 `/hmi`）；`?token=` → `Authorization: Bearer` 并摘除（同 rsiot-web）；
   - 磁盘静态加 ETag/304、HEAD 空体、缺失带扩展名资源 404、`Connection:` 点名头摘除、上游 30s 超时（502/504）。
   - 测试：`rsiot-desktop/webapp-host/tests/host.rs`、`rsiot-desktop/webapp-host/tests/external_dists.rs`（真实 `web/{admin,hmi,sim}` 冒烟 + C-7/C-8 契约断言）。
4. **hmi 模型路径核对**：`hmi-studio-v2/dist` 已按 `BASE_URL=/hmi/` 构建，模型引用为 `/hmi/models/*`（`/uploads/models/` 仅是遗留 URL 识别前缀），无需宿主额外根 `/models` 挂载。

### T2 首启配置 + 凭据（已实施，含一处设计修正）

- `core/src/first_run.rs`：`ensure_in(config, user_data_home)` 幂等生成 `rs-iot.toml`（强随机 `jwt_secret`、`api_port` 取 `[host].rsiot_base` 端口、lux = +1、`[lux]/[log]` 指向数据目录、`mqtt.host=""`）、`host.toml`（`[host]` 原样 + 挂载点解析为绝对路径）、`credentials.json`（0600，含 `applied` 标记）。数据目录按 D4：`portable.marker` → `./data`，否则 per-user（XDG / `%LOCALAPPDATA%`），两者皆无时明确报错并提示便携模式。
- `[app] first_run = true` 为显式开关（通用编排配置不受影响）；`start_services` 在启动前调用 `ensure`，服务 `args`/`env` 支持 `{data_dir}` 占位符；未点名 `start` 只起核心链（`required != false`），可选程序须显式点名（D14，原 `required` 字段未被使用）。
- **设计修正（必须）**：核心 `identity::bootstrap` 硬编码幂等创建 `admin/admin`，且没有任何配置项可指定初始口令（§8 核心首启强引导仍是外周遗留）。因此“生成随机口令写文件”本身不成立——桌面侧新增 `rotate_admin_password`：核心 ready 后用 `admin/admin` 登录 → `POST /api/v1/user/changepass` 换成随机口令；默认口令 401 且随机口令可登录 → 已应用；两者皆 401 → 用户已手改（凭据文件标 `manual`）。纯 loopback HTTP/1.1 实现（无新依赖），幂等、非致命（失败只告警），`doctor` 显示 `pending/ok`，`rsiotctl secure-admin` 可重试。真实栈联调已实证：`admin/admin` → 401，随机口令经 `/api/gw/login` → 200。
- 测试：`core/tests/first_run.rs`（7）、`core/tests/admin_rotate.rs`（4，mock 核心）、`core/tests/rsiot_stack.rs`（真实 rs-iot，门控 `RSIOT_DESKTOP_STACK_RSIOT`）。

### T6 CLI（已实施）

- `run_cli` 返回退出码契约：`0` 成功 · `2` 用法/配置错误（含未知命令、点名未知服务、配置缺失/损坏）· `3` 运行失败或 `doctor` 发现问题。
- 新命令：`init [--show-password]`（首启生成，口令默认不打 stdout）、`secure-admin`（口令轮换重试）、`doctor [--json]`（配置 / 数据目录 / 三份首启文件状态 / 各服务程序可定位（含 PATH 与 `.exe` 互补）/ 健康端口 free|listening / 目录可写）。
- 跨平台程序名：Windows 为无扩展名配置补 `.exe`；Linux/macOS 为 `x.exe` 配置回落 `x`（同一份 console.toml 两端可用）。
- 测试：`core/tests/cli.rs`（7）。

### T7 单窗口壳（代码已落，Docker `cargo check`/clippy 通过；真机断言待做）

- `webapp-host/assets/shell/`（改造自范本壳 UI，NOTICE 已记）：顶栏入口切换 + 单 iframe + 服务抽屉（状态/启停/进度/日志尾巴/关窗行为）+ 首启凭据弹窗（复制口令、勾选已改密后删除凭据文件）。
- `open_web_entry` 改为服务就绪校验后 `emit("web-entry")`，壳只改 iframe src（不再叠第二个 WebView 窗口）；`auto_start`/`auto_open` 在壳内接通；新增 `initial_credentials` / `dismiss_credentials` 命令；CSP `frame-src` 放行回环任意端口。
- `Cargo.toml` workspace `exclude = ["src-tauri"]`（壳独立锁文件/依赖，D1/D13）。

### T8 打包与真实栈联调（脚本与 Linux 栈已落；Windows 真机断言待做）

- `packaging/build-tauri-linux.sh`（Docker，产物 `target/tauri-linux/release/rsiot-desktop`）、`packaging/build-tauri-windows.sh`（cargo xwin，`target/tauri-windows/.../rsiot-desktop.exe`）、`packaging/build-package.sh`（便携包：`rsiotctl`/`webapp-host`/可选壳 + `bin/{rs-iot,simulator}` + `web/` + `console.toml` + `portable.marker` + 仿真器演示模型（`simulator-v2/examples/plant-demo.yaml` → `plant.demo.yaml`，`rest.bind` 改写 21030；`scripts/{plant_demo,pv_model}.lua`，HMI 因果演示画面依赖）+ `buildinfo.txt`（逐文件 sha256 + 来源 commit）+ 可选 zip；包内 `rsiotctl doctor` 门禁）。
- 本机 Linux 便携包实测（2026-12-29）：`build-package.sh --zip` 产出 188 MB 目录 / 61 MB zip；纯包内 `rsiotctl start` → `/`、`/hmi/` 200，`start simulator` → `/sim/`、`/api/sim/features`、`/api/sim/config/plant` 200；`admin/admin` 401、随机口令 200；`doctor` 全 ok；`stop` 后 21000/21001/21010/21030 全部释放。打包门禁曾抓到 `program = "webapp-host.exe"` 裸名在 Linux 无法解析 → `service_program` 增加“包根同名文件 + 平台互补扩展名”解析。
- `core/tests/rsiot_stack.rs`（门控）已在本机用真实 `rs-iot`（release）+ `webapp-host`（debug）+ `simulator-v2`（release）通过：首启生成 → 核心链启动 → `/metrics`、`/`、`/hmi/`、`/hmi/models/*` → 反代语义（`/api/rsiot/api/v1/*` 401、未知 `/api/*` 404）→ 口令轮换（`admin/admin` 401、随机口令 200、Bearer 可用）→ 显式 `start simulator` → `/sim/`、`/api/sim/*` → `stop` 后 21000/21010/21030 全部释放。
- 联调暴露并修复：`webapp-host` 对绝对挂载路径先 `trim_start_matches('/')` 再 join，导致首启生成的 `host.toml`（绝对挂载）全部 404；现绝对路径原样使用（含测试）。

### D6 profile 切换 / D9 服务目录（补齐，2026-12-29）

计划裁决中原本未实现的两项，本轮按 TDD 补齐：

- **D9 catalog**：`[catalog.<name>]` 内置模板（program/args/health/timeout/required + `enabled`），`[[services]].template` 引用；合并规则“实例非空字段覆盖模板，其余继承”；引用不存在/已禁用模板一律加载期报错。`packaging/console.toml` 已改为三服务全部走模板（`rsiot`/`host`/`simulator`），实例只写 id/name/覆盖项。`rsiotctl catalog [--json]` 列出模板、启用状态与引用实例；`snapshot` 暴露 `template`。全部配置结构加 `#[serde(deny_unknown_fields)]`（未知键 fail-fast，T1 原要求）。
- **D6 profile 切换**：活动 profile 解析顺序 env `RSIOT_DESKTOP_PROFILE` > 状态文件 `<state_dir>/profile` > `[app].default_profile` > `local`；`[profile.<name>]` 新增 `skip`（如 remote 跳过本地核心）。`start` 不拉起 skip 服务、显式点名报错；`status`/`snapshot` 暴露 `skipped`、活动 profile、是否远端、生效 `rsiot_base`。`rsiotctl profile [name]`（及壳顶栏下拉 → `set_profile`）切换：停掉新 profile 跳过且在跑的服务 → 停宿主 → 按 profile 重写 `host.toml` 的 `rsiot_base`（变化时）→ 拉起新 profile 核心链（宿主重启）；远端核心（非回环）不做首启口令轮换、壳不弹本机凭据。
- 测试：`core/tests/catalog.rs`（6）、`core/tests/profile.rs`（4，含切换时停核心/重写/重启宿主/切回恢复）；真实栈 `rsiot_stack` 追加 remote 切换断言（真核心停止、宿主重启、`/api/rsiot/*` 502、切回 401 恢复）。
- 顺带：`webapp-host` 的 502 测试改用临时死端口（本机 21000 曾被外部 `node scripts/sim-dev.mjs` 占用导致假红）。

### Windows 交叉编译（2026-12-29 本机实测；T7/T8 的 Windows 侧推进）

`packaging/build-tauri-windows.sh`（`cargo xwin`，`x86_64-pc-windows-msvc`）**首次即构建成功**（4m44s，无我方 crate 警告）：
产物 `target/tauri-windows/x86_64-pc-windows-msvc/release/rsiot-desktop.exe`，9.6 MB，
`file` = `PE32+ executable (GUI) x86-64, for MS Windows`，sha256 `b8f06a7e…`；
`objdump -p` 导入表只有系统 DLL（`kernel32/user32/combase/…`），**无 `WebView2Loader.dll`**
（wry 静态加载，目标机需装 WebView2 Runtime）；壳 UI（`assets/shell` 的 index/app.js/app.css）已按
`frontendDist` 嵌入。`core` 的 `#[cfg(windows)]` 分支（taskkill/进程树/`.exe` 解析）随该目标编译通过。

按报错修掉的三处真问题：

1. **`#[cfg(windows)]` 目标下的死代码**：`core/src/lib.rs` 的 `cli_tests` 帮助函数只被 `#[cfg(unix)]`
   用例使用；`core/tests/{cli,profile,first_run,cli_lifecycle}.rs` 里 unix 专属导入/API
   （`std::os::unix::fs::PermissionsExt`、`sh` 夹具、`status_json`、`count_processes_containing`）在
   Windows 目标下报 dead-code/unused。修法：帮助函数补一个跨平台用例
   （`status_works_without_spawning_anything`，断言不启动进程也能出状态）、unix 专属项加 `#[cfg(unix)]`、
   doctor 夹具改用 `shell_program()`（Windows 用 `cmd`）。
   验证：`cargo clippy -p rsiot-desktop-core --target x86_64-pc-windows-msvc --all-targets -- -D warnings` 通过。
2. **`build-package.sh --platform windows` 会把 Linux ELF 打进 `.exe` 包**（脚本原先固定
   `cargo build --release` + `target/release`，实测 `file target/release/webapp-host` = ELF）。
   改为 windows 档走 `cargo xwin build`，并对每个输入/产出二进制用 `file` 校验平台格式；
   双向实证：ELF 冒充 `RSIOT_BIN` → 退出码 1 并报 “rs-iot 不是 Windows 可执行文件”；
   PE 占位输入 → 包内 `rsiotctl.exe`/`webapp-host.exe` 全为 PE32+（56 MB 包，`buildinfo.txt` 记录真实构建命令）。
3. **`build-tauri-windows.sh` 原先不检查前置**（`cargo-xwin`/`llvm-rc`/rustup target 缺失时报错晦涩）。
   现启动前逐项检查并给修复指引；增量复跑 0.24s 通过。`ring`（reqwest→rustls）在 msvc 目标必须走
   xwin（直接 `cargo clippy --target *-msvc -p webapp-host` 会因 “GNU compiler is not supported” 失败），
   属预期，已在本仓 README 记录。

真实栈测试新增端口预检与覆盖（`RSIOT_DESKTOP_STACK_PORT_CORE/_HOST/_SIM`）：默认 21xxx 被别的进程占用时
显式跳过（内核的 TCP 健康检查会被他人监听满足 → 否则是令人困惑的假失败）；本轮在 21100/21110/21130
上**真跑通过**全链路（首启生成 → 核心/宿主 → 三前端 → 反代 → 口令轮换 → remote 切换 → stop 端口释放）。

### 验证（2026-12-29，本机）

- `rsiot-desktop`：`cargo test -j 2 -p rsiot-desktop-core -p webapp-host` → **85 通过 / 0 失败**（core：22 单测 + 12 生命周期 + 4 配置契约 + 6 catalog + 4 profile + 7 CLI + 7 首启 + 4 口令轮换 = 66；host：5 + 11 + 3 = 19）；门控 `--test rsiot_stack`（真实 rs-iot/simulator 含 profile 切换；未设 `RSIOT_DESKTOP_STACK_RSIOT` 时空跑跳过）；`cargo clippy -p rsiot-desktop-core --target x86_64-pc-windows-msvc --all-targets -- -D warnings` 通过；Windows 壳 `cargo xwin` 构建成功（PE32+，见上节）、`cargo fmt --all --check`、`cargo clippy -j 2 -p webapp-host -p rsiot-desktop-core --all-targets -- -D warnings`；壳：Docker 镜像内 `cargo check --lib` + `cargo clippy --all-targets -- -D warnings`、`node --check` 壳 JS
- `rs-iot`：`cargo test -j 2 -p rsiot-web`、`cargo fmt --all -- --check`、`cargo clippy -j 2 -p rsiot-web --all-targets -- -D warnings`、`python3 scripts/check_docs.py`、`python3 scripts/check_layers.py`
- `simulator-v2`：`cargo test -j 2 -p simulator --test web_e2e --test console_dir_e2e`、`cargo fmt --all -- --check`、`cargo clippy -j 2 -p simulator --all-targets -- -D warnings`、`python3 tools/check_schema.py`
