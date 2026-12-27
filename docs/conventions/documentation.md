# rs-iot 文档管理规范

> **状态**：有效（宪法级约束，新增/移动/归档文档必读）
> **日期**：2026-08-19（随 2026-08-19 文档重组建立）
> **类型**：convention

本规范定义 rs-iot 仓库文档的目录分域、命名、元数据、索引与生命周期。2026-08-17 归档 30 个过时文档（commit 66945dd）时因无引用清理约定遗留 8 组断链——本规范的归档流程即为吸取该教训而设。

## 1. 目录结构（六类分域）

| 目录 | 定位（回答的问题） | 放什么 | 不放什么 |
|---|---|---|---|
| `guides/` | 怎么用 / 怎么开发（how-to） | 面向使用者和开发者的操作指南 | 接口字段逐条罗列（→ reference） |
| `reference/` | 是什么（what） | REST API 全表、二进制协议规约等权威接口描述 | 教程式引导（→ guides） |
| `conventions/` | 必须遵守什么（must） | 埋点规范、本规范等约束性文档 | 可选建议、背景介绍 |
| `decisions/` | 为什么选 X（why，ADR） | 技术选型、方案取舍的决策记录，结论导向 | 完整实施方案（→ designs） |
| `designs/` | 怎么建（what to build） | 设计定稿：架构、模块、子系统设计文档 | 部署操作（→ ops）、决策论证（→ decisions） |
| `ops/` | 怎么部署/维护（run） | 部署手册、现场测试手册、上游同步维护策略、调优记录 | 开发向内容（→ guides） |
| `ops/releases/` | **发布档案**（不可变历史凭证） | 每个里程碑的发布说明：升级必读/新能力/已知限制 | 活文档（发布后不再改写，勘误以新档案追加） |

新文档**先选域再落笔**；跨域内容按"主要目的"归类，并在文首链接另一域的配套文档。

例外位置（不属于 `docs/`，但属文档体系）：

- 根 `README.md`（项目门面）、`AGENTS.md`（AI 协作指令 + 项目地图）
- `examples/*/README.md`、`field-kit/README.md`（代码资产的就近说明，随资产移动）
- 子 crate（`crates/*`）的 README 应随各自演进补建；管理台前端 README 在 `frontend-v2/README.md`

## 1.5 职责矩阵与详略基准（谁细化、谁精炼）

**原则**：详略由读者决定，不由主题决定——同一主题在"门面/索引"里**必须精炼**（结论
+ 指针），在"权威源"里**必须细化**（可照抄执行、可追溯凭证）。冗余是漂移的根因：
同一事实出现两处，改一处漏一处，两份都会存在。

| 文档 | 读者 | 职责 | 详略基准（必须） | 禁止 |
|---|---|---|---|---|
| 根 `README.md` | 第一次接触的人 | 门面：是什么 / 能干什么 / 怎么跑起来 | **精炼**：特性给结论一行、快速上手命令可直接执行、架构图只到进程级 | 穷举清单（协议/路由/端点全表）、实现细节、发布历史、逐里程碑验收细节 |
| `AGENTS.md` | AI 协作者 | 项目地图 + 硬约束 + 门禁入口 | **精炼**：目录级事实与边界；每条约束一句话 | 复述架构推导、复述接口字段、复述验证步骤细节（→ testing guide） |
| `docs/architecture.md` | 要改核心的人 | 架构**为什么**如此 + 模块职责 + 存储布局 + 关键不变量 | **细化**：机制/边界/证据 + 指向设计与测试 | 逐端点参数表（→ reference）、逐条验证步骤（→ testing guide） |
| `docs/reference/rest-api.md` | 要调用的人 | 契约**是什么**（唯一权威） | **细化**：参数/响应/错误码/兼容性逐条完整，可照抄 curl | 设计动机、实现细节、测试过程 |
| `docs/guides/*.md` | 要动手的人 | 怎么做（可照抄的步骤） | **细化**：命令、判据、失败处置 | 复述 reference 字段表、复述 architecture 推导 |
| `docs/designs/`、`docs/decisions/` | 追溯者 | 一次性定稿：怎么建 / 为什么选 X | **细化但冻结**：定稿后只允许回写状态与实施凭证 | 长期维护成"当前事实"（当前事实归活文档） |
| `docs/ops/` | 运维 | 怎么部署/维护 | **细化**：环境、参数、恢复步骤 | 开发向内容 |
| `docs/conventions/` | 全体 | 必须遵守什么 | **细化**：约束 + 校验方式 | 可选建议、背景铺陈 |
| `docs/README.md` | 全体 | 唯一索引（主题链路 + 分域清单） | **精炼**：只给状态词与链接，不复述内容 | 塞入正文知识 |
| 代码就近 `README`（`scripts/*/`、`examples/*/`） | 用该资产的人 | 该资产怎么用、**实测结论与历史基线** | **细化**：完整步骤 + 时点数据 | 冒充全局事实（必须写清 release/commit 与时点） |

**事实类型 → 唯一权威源 → 允许的其他位置形态**（其他位置只准放指针或≤1 行摘要）：

| 事实类型 | 唯一权威源 | 其他位置 |
|---|---|---|
| REST/端点契约 | `reference/rest-api.md` | 一句结论 + 章节指针 |
| 架构机制/不变量 | `docs/architecture.md` | 一句结论 + 指针 |
| 验证命令与门禁 | `guides/testing-and-verification.md` + `justfile`（可执行事实源） | 只写命令名（`just check`） |
| 性能/容量实测 | `architecture.md` §3（结论）+ `scripts/capacity-bench/README.md`（口径/踩坑/逐轮） | 数字必须带 release + 时点 |
| 存储布局 | `architecture.md` §三 | 一句 + 指针 |
| 上游补丁清单 | `ops/lux-upstream-sync-strategy.md` §四 | "清单见 §四"，不复制条数 |
| 协议/插件清单 | 代码 `name()` + 根 `README` 特性节（穷举的唯一允许处） | 示意性列表须注明"（示意）" |
| 发布内容 | `ops/releases/`（不可变档案） | 不重复罗列 |
| 任务状态与待办 | 该文档头部 `**状态**`/`**遗留**` + `docs/README.md` 状态列 | `AGENTS.md`「当前未完成工作」只放指针（≤8 条）——详见 [task-tracking.md](task-tracking.md) |

**防腐三条**（本节是文档类改动的评审依据）：

1. **穷举复制禁令**：清单/表/字段集只存在于权威源。其他位置需要时给指针。
   例外：根 `README` 的特性节允许穷举插件名（门面即卖点）。
2. **易腐坏计数禁令**：文档正文**不得**写无时点的快照计数（"28 个 routes""45 个测试"
   "16 builtin" 一类必然漂移）。要么写成可由仓库生成的形式（`ls tests/*.rs | wc -l`），
   要么写成"若干，清单见 X"，要么标注时点（`tests/` 68 个，2026-12-18 时点）。
   机械检查：`scripts/check_docs.py` 第 7 项——`AGENTS.md` 与 `docs/` 正文中的
   `[0-9]+ 个 (routes|builtin|内置插件|插件|测试|md|补丁|端点|family)` 若**同行无时点**
   （`YYYY-MM-DD`）、无生成式（`wc -l`）或权威源指针（`清单见`/`唯一权威源`）即报错。
   **豁免**：根 `README.md`（门面特性节）与本规范自身（要写反例）；`designs/`+
   `decisions/`（一次性定稿，数字是当时的历史凭证，按 §6 只回写状态不改写正文）；
   `ops/releases/`（不可变发布档案）。
3. **同步义务**（改 A 必须同 PR 检查 B）：
   - 改存储布局/runtime 拓扑 → `architecture.md` §三 + `rest-api.md` 总览表 +
     `AGENTS.md` 存储布局节 + 所有含 `redis-cli`/RESP 验证命令的文档；
   - 改 REST 契约 → `rest-api.md`（唯一权威）+ 索引主题行；
   - 加/删插件 → 根 `README` 特性节 + `AGENTS.md` 地图 + `testing-and-verification.md`
     协议验证表 + `docs/README.md` 主题行；
   - 架构级替换 → 宪法 §6 的 `superseded` 回写。

## 2. 命名规范

- **活文档**（guides / reference / conventions / ops，随代码演进持续维护）：语义名 kebab-case，如 `lua-script-guide.md`、`rest-api.md`。不带日期——活文档的修改历史在 git。
- **一次性文档**（designs / decisions，定稿后基本不改）：`YYYY-MM-DD-<topic>[-design].md` 日期前缀，如 `2026-08-17-eip-client-design.md`。日期 = 定稿日；版本迭代（v1→v2→v3）新开文件，旧版归档。
- 禁止再使用无日期的 `plan-*.md` 平铺命名（2026-08-19 重组前的旧形态，已全部迁移）。

## 3. 头部元数据与实施块

每个文档标题下必须有状态块（blockquote 风格）。**designs / decisions（一次性文档）用完整块**——实施块字段是"单看文档即知实施状态"的关键，也是 `scripts/check_docs.py` 的校验对象：

```markdown
> **状态**：implemented / partially-implemented / accepted / in-review / draft / superseded（+ 一句话说明）
> **日期**：YYYY-MM-DD（定稿）
> **实施**：YYYY-MM-DD `commit-hash` 说明（→ `hash` 收尾）；未实施写"未开始"
> **代码**：落地代码位置（`src/...` / `crates/...`）
> **测试**：测试位置（`tests/...` / crate 内单测）
> **遗留**：未实施部分；全部实施写"无"
> **任务前缀**：可选，`^[A-Z][A-Z0-9]{1,5}$` 且全仓唯一（用于跨文档短号引用，见 [task-tracking.md](task-tracking.md) §2.3）
```

**guides / reference / conventions / ops（活文档）用简块**：

```markdown
> **状态**：活文档 / 有效 / implemented（+ 随什么演进/待什么核对的一句话）
```

状态取值与流转（designs / decisions 受控，scripts 校验）：

| 状态 | 含义 | 实施块要求 |
|---|---|---|
| `draft` | 起草/讨论中，结论未定 | 实施写"未开始" |
| `in-review` | 待评审 | 同上 |
| `accepted` | 定稿待实施 | 同上 + **遗留**写"全部（…）" |
| `partially-implemented` | 部分落地（最常见形态：分阶段设计走完第一阶段） | 必填实施/代码 + **遗留列明未实施部分** |
| `implemented` | 已全部落地（落地后**回写**此状态 + 实施 commit） | 必填实施/代码；遗留写"无" |
| `已发布` | `ops/releases/` 专用（非受控状态机） | 仅需状态块；豁免索引登记与状态词校验 |
| `superseded` | **被后续设计/决策取代**（架构级替换的唯一合法标记） | 必填 **`> **取代者**：**` 指针（新文档相对链接 + 一句话差异）；索引标记「已被取代」 |
| `活文档` / `有效` / `已废止` | 活文档持续维护 / 规范生效、停用 | 不适用（简块） |
| `archived` | 过时归档（git rm，不在仓库出现） | 不适用 |

**实施凭证挖法**：`git log --format="%h %ad %s" --date=short --grep="<关键词>"` 或 `--diff-filter=A -- <代码路径>`。挖不到精确 commit 的用里程碑号（M10/P1#2）代替，但优先 commit——它可点击追溯。

与代码冲突时以代码为准，并回改文档（既有约定，见 designs 文档）。

**任务视角的补充**（登记→评审→实施→回写→归档、任务号与跨文档引用、Agent 30 秒入口）见
[task-tracking.md](task-tracking.md)；本节只定义状态机与实施块格式，不复述其流程。

## 4. 索引义务

`docs/README.md` 是文档体系的唯一索引，含两个视图：

- **主题链路视图**（表 1）：按功能主题串起 决策 → 设计 → 代码 → 测试 → 指南，每环带实施状态。这是团队成员"一眼看清哪些已实现/未实现、链路在哪"的入口。**新设计文档定稿或实施状态变化时，必须同 PR 更新对应主题行**；出现新主题（如新南向协议成体系）时加行。
- **分域索引**（表 2+）：六个域的文件级清单，新增/移动/改名/归档必须同步。

索引更新与 `AGENTS.md`（项目地图）、根 `README.md` 的同步检查在同一次提交内完成；`scripts/check_docs.py` 会校验索引登记与状态标记对齐。

## 5. 引用规则

- 文档互链用**相对路径**（如 `guides/lua-script-guide.md` 链接 `../reference/rest-api.md`）。
- 禁止链接仓库外绝对路径（`E:\MyCode\...`）——外部资料以文字注明出处（如 eip 设计引用《RUST生态-工业协议研究报告》）。
- **跨仓引用用行内代码、不做 Markdown 链接**：工作区同级仓库（如 `../iot-script-hub/docs/...`、`../networking/vnt2/docs/...`）的文档在本地存在、但 CI 只检出本仓，做成相对链接会让 `check_docs.py` 在 CI 判红。统一写 `` `../<repo>/<path>` ``（可选在括号里注明"跨仓"）。`check_docs.py` 的链接校验只覆盖仓内目标。
- **单一权威源**：一个主题一个权威文档，其他文档只链接不复制。协议细节以 `reference/external-plugin-protocol.md` 为准，指南不复述字段表。
- 引用已归档文档时写明「已归档，git 历史 66945dd 可溯」式标注，不留死链接。
- **文档 ↔ 代码双向链接**：设计文档头部 `**代码**` 字段指向落地代码（doc → code）；落地代码的模块头 `//!` doc 注释注明设计文档路径（code → doc，如 `src/io_trace.rs:3`）。新模块/子系统落地时必须补反向链接，让追溯双向可走。
- **整目录归档不改写冻结文档**：designs/decisions 里的代码路径是定稿时的事实，目录归档改名后**不回改**这些正文。做法是在 `scripts/check_docs.py` 的 `ARCHIVED_PREFIXES` 登记一条别名（旧前缀 → 归档前缀 + 日期），校验时旧路径解析到归档位置。活文档（guides/reference/ops/AGENTS/README）里的路径则**必须**同步改成新位置。

## 6. 生命周期与归档

1. **创建**：选域 → 命名 → 头部元数据 → 登记索引 → 提交。
2. **实施回写**：设计/决策落地后回写状态为 `implemented`（含偏差说明）。
2b. **取代回写**：任何"架构级替换"（模块搬迁/机制换型/依赖替换）发生后，旧文档必须回写
   `superseded` + `**取代者**` 指针——**禁止**让旧文档保持 `implemented` 而与新事实并存
   （这是"同名文档两套事实"的唯一根因，2026-10-27 审查实证）。
3. **归档**：被新版本替代或内容全面过时 → `git rm`（git 历史即归档，不建 `.bak/` 物理副本——2026-08-17 的 `.bak/` 物理保留实践已被证明无人维护）→ **清理全部引用**（见第 7 节清单）→ 提交信息注明 `chore(docs): 归档 N 个过时文档（<原因>）`。
   - **代码目录归档**（整块前端/子 crate 下线）另有两条路：需要保留可构建的回退副本时用 `git mv <dir> <dir>-v1`（未跟踪的 `node_modules`/`dist` 随目录搬走，不删），否则 `git rm -r`（历史即归档）。两种都要登记 `scripts/check_docs.py` 的 `ARCHIVED_PREFIXES` 别名（§5），并把活文档里的路径改到新位置。先例：管理台 v1 `frontend/` → `frontend-v1/`（2026-12-28，`docs/ops/frontend-v2-cutover.md`）。

## 7. 移动 / 改名 / 归档检查清单

结构变更（mv / rename / rm）前，按此清单搜索并同步更新引用：

- [ ] `AGENTS.md`（最大引用源，12+ 处）
- [ ] 根 `README.md`
- [ ] `docs/README.md` 索引
- [ ] 其他 `docs/**/*.md` 互链（`rg '\]\([^)]*\.md' docs/`）
- [ ] 源码 `//!` / `///` doc 注释（`rg 'docs/' src/ crates/`）
- [ ] `Cargo.toml`、`.github/workflows/*.yml` 注释
- [ ] `examples/**`（README + py/go/lua 源码注释，相对路径最脆弱）
- [ ] `field-kit/README.md`

验证：`rg '<旧路径>'` 全仓库零残留 + 索引链接逐一可解析。

## 8. 校验（scripts/check_docs.py）

`python3 scripts/check_docs.py`（仓库根执行，CI `docs` job 强制）校验：

1. docs/ 全部文档（索引除外）必有头部状态块；designs/decisions 状态词受控
   （implemented / partially-implemented / accepted / in-review / draft / **superseded**）；
2. `implemented` / `partially-implemented` / `superseded` 必填 **实施** + **代码** 字段；
   部分实施必列 **遗留**，superseded 必填 **取代者** 指针；
3. designs/decisions/guides/reference/ops 每篇在 `docs/README.md` 有**独立索引行**（表格行以文件名链接单元格开头），designs/decisions 另校验状态标记与头部一致；`ops/releases/`
   为不可变发布档案，豁免索引与状态词（但仍须状态块）；
4. 全部 git 跟踪 md 的相对链接目标存在；
5. **正文反引号内的 `src|tests|crates|frontend*/` 路径必须真实存在**（跨仓 tsink/lux、
   上游 crate、显式标注"已删除/已退役"、计划稿候选路径豁免——按**同行**判定；已登记
   `ARCHIVED_PREFIXES` 的旧前缀解析到归档目录，见 §5）；
6. **`docs/plans/` 不得存在**（2026-10-27 已并入 `designs/`；新计划放 designs + 日期前缀）。
7. **易腐坏快照计数**（§1.5 防腐第 2 条）：活文档与 `AGENTS.md` 正文中的
   `[0-9]+ 个 (routes|builtin|内置插件|插件|测试|md|补丁|端点|family)` 必须同行带
   时点 / 生成式 / 权威源指针；定稿（designs、decisions）、发布档案与根 README 豁免。

改文档后本地先跑一遍再提交；CI 红了按报错逐条修（规范 §3/§4/§5）。

## 9. 提交规范

沿用 Conventional Commits + 中文（与仓库一致）：

- 结构变更：`docs: 重组文档目录——<说明>`
- 新增/修改：`docs(<scope>): <说明>`（scope 用主题，如 `docs(lua)`、`docs(plan)`、`docs(spec)`）
- 归档：`chore(docs): 归档 N 个过时文档（<原因>）`
