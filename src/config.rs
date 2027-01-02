use crate::error::RsIotError;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// EventBus broadcast 容量默认值（R6/C 阶段 T2）。pub 供无完整配置的场景
/// （install/uninstall 管理命令的 `init_tracing(None)`）引用同一默认。
pub const DEFAULT_EVENT_BUS_CAPACITY: usize = 256;

/// rtdata 内存 runtime 的默认内存预算（MiB）。
///
/// 最新值缓存必须有界：超限时 lux 按 `NoEviction` 拒绝写入（保留已有最新值），
/// 不能像配置库那样无限增长拖垮进程。可按部署规模通过 `[rtdata].max_memory_mb`
/// 调整。
pub const DEFAULT_RTDATA_MAX_MEMORY_MB: usize = 512;

/// rtdata 内存预算上限（MiB），与 `HistoryConfig::memory_limit_mb` 保持一致。
const RTDATA_MAX_MEMORY_MB_LIMIT: usize = 1 << 20;

/// 默认 JWT 密钥（与 Lite_IOT 对齐的兼容值）。**可预测的公开常量**——
/// 生产部署必须显式配置强密钥；启动时对默认值打 error 提示（不拒启，
/// 审计 B3 裁定非破坏护栏）。
pub const DEFAULT_JWT_SECRET: &str = "qwerty1234567890asdfgh1234567890";

/// sidecar 心跳失联判定默认秒数（bridge 服务端默认值）。
///
/// **单源纪律（审计 B6）**：`BridgeRegistry::new()` 用它构造默认心跳值，sidecar_client
/// task 再从 `BridgeRegistry::hb_timeout()` 取——两端不得各自定义同一失联参数，
/// 漂移会出现 server 判失联/client 自认健康的幽灵断连。`[bridge].heartbeat_timeout_secs`
/// 配置项经 `BridgeRegistry::with_hb_timeout()` 生效（下限 1s 钳制），本常量只是缺省。
pub const DEFAULT_HEARTBEAT_TIMEOUT_SECS: u64 = 15;

/// 官方脚本市场目录（iot-script-hub，只读公开）。
///
/// 开箱默认：不配置也能 `/lua/packages/catalog|sync`；要指向自建/镜像时覆盖
/// `lua_package_catalog_url`，设为空串 `""` 则显式禁用（离线盒）。
pub const OFFICIAL_LUA_CATALOG_URL: &str = "https://luascr.px.metme.top/catalog";
/// 官方设备模型市场（device-model-platform，只读公开）。
pub const OFFICIAL_DEVMODEL_CATALOG_URL: &str = "https://models.px.metme.top";
/// 官方脚本市场目录验签公钥（32 字节 ed25519，hex；公钥非秘密）。
///
/// 由 Hub 签名私钥派生、经线上 `index.json` + `.sig` 验签核对（2026-12-24，
/// 见 iot-script-hub 仓库 `docs/ops/2026-12-24-deployment.md` §7）。
/// 内置为默认信任锚：默认目录若还要用户手配信任，就等于没有默认市场。
pub const OFFICIAL_LUA_CATALOG_VERIFY_KEY: &str =
    "748846d5147e52dba4ae520a28d8315c8b5227a7bb9bca2f0238d93d2b229890";

/// 默认脚本市场 = 官方目录。
fn default_lua_catalog_url() -> Option<String> {
    Some(OFFICIAL_LUA_CATALOG_URL.to_owned())
}

/// 默认设备模型市场 = 官方平台。
fn default_devmodel_catalog_url() -> Option<String> {
    Some(OFFICIAL_DEVMODEL_CATALOG_URL.to_owned())
}

/// 市场地址序列化：`None` 写成空串 `""`（显式禁用），否则原值——
/// 否则禁用状态落盘后被 `serde(default)` 还原成官方地址。
fn serialize_catalog_url<S>(value: &Option<String>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serializer.serialize_str(value.as_deref().unwrap_or(""))
}

/// 单条目录源信任绑定（P0）：该 catalog URL 只接受这些 ed25519 公钥签名的索引；
/// `publishers` 非空时只允许 sync 白名单内 publisher 的包。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogTrust {
    /// 目录基址（与 sync 的 catalog_url 归一化后精确匹配，如 `https://host/catalog`）。
    pub url: String,
    /// 32 字节 ed25519 公钥 hex（不合并全局 `lua_package_verify_keys`）。
    #[serde(default)]
    pub keys: Vec<String>,
    /// 允许的 publisher 列表；空 = 不限制。
    #[serde(default)]
    pub publishers: Vec<String>,
}

/// 应用总配置。从 toml 加载，缺失字段走 Default。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// lux 嵌入数据库配置
    pub lux: LuxConfig,
    /// REST API 端口（M3）
    pub api_port: u16,
    /// REST API 绑定地址（审计 B3 增量配置：与 lux/bridge 的 bind_host 姿态
    /// 对齐；默认 "0.0.0.0" **保持既有行为不变**，跨机部署需 JWT 强密钥 +
    /// 显式绑定）。旧配置文件无此键走默认。
    pub api_bind_host: String,
    /// JWT 签名密钥（HS256，32 字节）。默认值与 Lite_IOT 对齐。
    pub jwt_secret: String,
    /// 北向 MQTT broker（T8 起等价生成默认 luaNorth 实例 mqtt-pub-default；
    /// 细粒度控制可自建 luaNorth 实例）
    pub mqtt: MqttConfig,
    /// 日志配置（终端 + 可选文件轮转）。
    pub log: LogConfig,
    /// 外部插件 bridge 配置（进程外南向插件经 TCP 接入）。
    pub bridge: BridgeConfig,
    /// pipeline 数据面配置（worker 数等）。
    pub pipeline: PipelineConfig,
    /// [history] 历史时序存储配置（L2 部署期开关，详见 `HistoryConfig`）。
    #[serde(default)]
    pub history: HistoryConfig,
    /// [rtdata] 实时数据订阅配置（读源实现选型，详见 `RtdataConfig`）。
    #[serde(default)]
    pub rtdata: RtdataConfig,
    /// [meta] 画面/主题文档版本管理配置（P0，design 2026-10-30-screen-versioning）。
    #[serde(default)]
    pub meta: MetaConfig,
    /// Lua stdlib 官方源/镜像 upstream 基址（设计 §3.6 D1/D2）。
    /// `POST /api/v1/lua/stdlib/sync` body 未传 upstream 时用它；内网镜像 =
    /// 官方静态目录完整拷贝，改此键指向镜像即切换。v1 占位官方 Pages URL（T13 建置）；
    /// 正式发布后此处改正式 URL（rsiot-lualib docs/PUBLISH.md runbook）。
    pub lua_stdlib_upstream: String,
    /// Lua stdlib 持久化 pin 版本（§3.3：默认锁定；`auto` 跟随 latest 须显式）。
    /// sync 解析顺序：body.pin（显式版本或 "auto"）> 此键 > 锁定本地已装版本。
    /// None = 未显式配置（回落"锁定本地已装版本"，首装无 index 时取 latest）。
    pub lua_stdlib_pin: Option<String>,
    /// Lua 脚本根目录（默认 `scripts`）。测试与非常规部署可覆盖；所有
    /// `/api/v1/lua/*` 文件端点与包管理器共用同一根目录，避免读写分叉。
    pub lua_scripts_root: String,
    /// Lua 包目录源基址。缺省 = 官方市场 [`OFFICIAL_LUA_CATALOG_URL`]（开箱可用，
    /// 自动信任官方公钥）；指向自建/镜像时覆盖本键并配 `lua_package_catalog_trust`；
    /// 空串 `""` = 显式禁用（此时 sync 必须显式传 `catalog_url`）。
    #[serde(
        default = "default_lua_catalog_url",
        serialize_with = "serialize_catalog_url"
    )]
    pub lua_package_catalog_url: Option<String>,
    /// Lua 包目录源 Bearer token（可选；绝不回显/落日志）。
    pub lua_package_catalog_token: Option<String>,
    /// 目录索引额外信任锚（32 字节 ed25519 公钥 hex 数组）。自建 Hub 把发布
    /// 公钥配置在此；内置官方公钥集继续生效（多钥轮换）。
    /// **P0 起推荐改用 `lua_package_catalog_trust` 按目录绑定**；本键保留为
    /// 未绑定目录的回退信任集（兼容旧配置）。
    pub lua_package_verify_keys: Vec<String>,
    /// 按目录源绑定的信任条目（P0）：命中时只用该条目 keys，不合并全局/官方钥。
    pub lua_package_catalog_trust: Vec<CatalogTrust>,
    /// 每个包本地缓存保留的版本数（默认 3；当前安装版本永不淘汰）。
    pub lua_package_cache_versions: usize,
    /// 设备模型平台基址（V2G-G7 主动拉取）。缺省 = 官方市场
    /// [`OFFICIAL_DEVMODEL_CATALOG_URL`]（开箱可用）；空串 `""` = 显式禁用。
    /// 复用 `lua-http` 的 reqwest 出站栈。
    #[serde(
        default = "default_devmodel_catalog_url",
        serialize_with = "serialize_catalog_url"
    )]
    pub devmodel_catalog_url: Option<String>,
    /// 设备模型平台 Bearer token（可选；绝不回显/落日志）。
    pub devmodel_catalog_token: Option<String>,
    /// 设备模型平台消费投影默认值（`catalog`/`pull` 未显式传 `projection` 时使用）。
    pub devmodel_projection: String,
    /// `[networking]` mole 反代编排配置（RPX P0 只读 + P1 写路径；默认关，存量配置零变化）。
    #[serde(default)]
    pub networking: NetworkingConfig,
    /// `[vnt2]` vnt2 组网编排配置（V2B-13；默认关，存量配置零变化）。
    #[serde(default)]
    pub vnt2: Vnt2Config,
    /// EventBus broadcast 容量（R6/C 阶段 T2）。Rtdata 载荷带 samples 后事件
    /// 变大，慢 SSE 消费者更易 lagged 丢帧；持续增长 `rs_iot_sse_lagged_total`
    /// 时可调大此值（默认 256 对标 hub）。**内存口径**：Rtdata 通知已按点数/字节
    /// 预算分块（单事件上限约百 KB 级），ring 最坏 ≈ 容量 × 单块体积；调大前先估内存。
    pub event_bus_capacity: usize,
    /// 部署期指定的网关 ID（hwid 覆盖）。空 = 启动时按硬件自动生成
    /// （`hwid::hardware_id()`，sha256(CPU brand+ARCH) 前缀 eiot——同型号 CPU 会撞号，
    /// 多网关接同一平台需在部署时指定唯一值）。
    #[serde(default)]
    pub hwid: String,
}

/// lux ServerConfig 的子集映射（仅暴露我们关心的字段）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LuxConfig {
    /// RESP 端口。默认 6390，避开本机 redis 6379。
    pub port: u16,
    /// 绑定地址。默认 loopback。
    pub bind_host: String,
    /// RESP 密码（D-LUX-1）。仅非 loopback 绑定时生效——启动校验
    /// （`db::validate_lux_bind`）强制要求非空，否则拒绝启动；loopback
    /// 部署保持无密码单机信任模型（缺省空串）。
    pub password: String,
    /// 数据目录（lux.dat 快照 + Tiered WAL 落盘点）。
    pub data_dir: String,
    /// 后台快照间隔（秒）。Tiered 下用于截断 WAL，不可为 0。
    pub save_interval_secs: u64,
}

/// 北向 MQTT broker 配置。
///
/// T8 迁移语义：编排层（`run_app_with_shutdown`）据此**等价生成**默认 luaNorth
/// 实例（`mqtt-pub-default`，内置 mqttPub 兼容脚本 `scripts/_builtin-north-compat/`）
/// ——host 非空即生成，`host = ""` 为显式关闭；细粒度控制（独立脚本/批量节奏/
/// 多 broker）可自建 luaNorth 实例（REST `instances` 配置，与默认实例互不干扰）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MqttConfig {
    /// broker 主机（公网或本地 mosquitto 等）。空串 = 不生成默认北向实例。
    pub host: String,
    /// broker 端口（默认 1883）。
    pub port: u16,
    /// 用户名（匿名 broker 留 None）。
    pub username: Option<String>,
    /// 密码（支持 `secret:<ref>` 引用——luaNorth 连接序列解析 lux secrets 表）。
    pub password: Option<String>,
    /// 北向发布周期（秒）：映射默认实例的 `period` 与 `batch_max_secs`——每隔该
    /// 时长从 lux 抽取 rtdata 发布。
    pub publish_interval_secs: u64,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            lux: LuxConfig::default(),
            // 2026-08-26 用户裁决统一 8790（测试验证阶段无兼容负担；
            // `rs-iot mcp` 缺省 RSIOT_BASE 与 rsiot-gateway 默认基址同为 8790，
            // 三处口径自此一致——原 8780 为 Lite_IOT 沿袭值）。
            api_port: 8790,
            api_bind_host: "0.0.0.0".into(),
            jwt_secret: DEFAULT_JWT_SECRET.into(),
            mqtt: MqttConfig::default(),
            log: LogConfig::default(),
            bridge: BridgeConfig::default(),
            pipeline: PipelineConfig::default(),
            history: HistoryConfig::default(),
            rtdata: RtdataConfig::default(),
            meta: MetaConfig::default(),
            lua_stdlib_upstream: "https://rsiot.github.io/lualib/".into(),
            lua_stdlib_pin: None,
            lua_scripts_root: "scripts".into(),
            lua_package_catalog_url: default_lua_catalog_url(),
            lua_package_catalog_token: None,
            lua_package_verify_keys: Vec::new(),
            lua_package_catalog_trust: Vec::new(),
            lua_package_cache_versions: 3,
            devmodel_catalog_url: default_devmodel_catalog_url(),
            devmodel_catalog_token: None,
            devmodel_projection: "rs-iot-edge@3".into(),
            networking: NetworkingConfig::default(),
            vnt2: Vnt2Config::default(),
            event_bus_capacity: DEFAULT_EVENT_BUS_CAPACITY,
            hwid: String::new(),
        }
    }
}

impl Default for LuxConfig {
    fn default() -> Self {
        Self {
            port: 6390,
            bind_host: "127.0.0.1".into(),
            password: String::new(),
            data_dir: "./data/lux".into(),
            save_interval_secs: 300,
        }
    }
}

impl Default for MqttConfig {
    fn default() -> Self {
        Self {
            host: "localhost".into(),
            port: 1883,
            username: None,
            password: None,
            publish_interval_secs: 5,
        }
    }
}

/// `[networking]` mole 反代编排配置（RPX P0 只读 + P1 写路径 + T3 受管进程/auto_start）。
///
/// **默认关**：`enabled=false` 时 `netop` 不发任何出站请求、不 spawn 进程，
/// `sysstatus`/`/integrations` 只报「未启用」，存量部署逐字段不变。
/// `server_token` 推荐 `secret:<ref>`（经 `db/secrets` 解析，不入日志/响应）；
/// `node_token` 同理；字面值仅开发验证用。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkingConfig {
    /// 是否启用反代编排（默认 false）。
    pub enabled: bool,
    /// mole server 基址（如 `https://mole.example`）；None = 未配置。
    pub server_url: Option<String>,
    /// mole 节点 ID（= server `clientId`；8 位小写字母数字且首字符为字母）。
    /// 部署期显式配置；缺省仅当 `hwid` 本身是合法节点 ID 时回退，否则视为未配置。
    pub client_id: Option<String>,
    /// mole server **API** 访问令牌（JWT 或全局 AccessKey；`secret:<ref>` 或字面值；绝不回显）。
    pub server_token: Option<String>,
    /// mole client 节点接入令牌（`-token`，用户级 `mat_...` 或兼容 nodetoken；仅 managed 需要）。
    pub node_token: Option<String>,
    /// 隧道名 / mappingName（小写字母数字，默认 `rsiot`）；对外子域名为 `<mapping>-<nodeId>`。
    pub mapping_name: String,
    /// mole client 内置 REST 地址（默认 `127.0.0.1:59870`，无鉴权仅本机，只作回读）。
    pub client_rest: String,
    /// 受管 client 连接 server 控制口的地址（`host:port` / `tcp://` / `tls://` / `ws://` / `wss://`）；
    /// None = 从 `server_url` 主机名 + `:9981` 推导。
    pub client_server: Option<String>,
    /// 受管 mole client 可执行文件路径或命令名（None = `moleagent-client`）。
    pub client_binary: Option<String>,
    /// 反代目标（默认本机 rs-iot API `127.0.0.1:20000`）。
    pub target: String,
    /// 运行方式：`delegated`（warden/systemd 已管，只探测）| `managed`（rs-iot 拉起并监督）。
    pub runtime_mode: String,
    /// 探针周期秒（P0 仅供前端轮询参考；服务端不后台定时探测）。
    pub probe_secs: u64,
    /// 是否随 rs-iot 启动自动拉起（managed）并建隧道。
    pub auto_start: bool,
}

impl Default for NetworkingConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            server_url: None,
            client_id: None,
            server_token: None,
            node_token: None,
            mapping_name: "rsiot".into(),
            client_rest: "127.0.0.1:59870".into(),
            client_server: None,
            client_binary: None,
            target: "127.0.0.1:20000".into(),
            runtime_mode: "delegated".into(),
            probe_secs: 30,
            auto_start: false,
        }
    }
}

/// `[vnt2]` vnt2 组网编排配置（V2B-13；ADR `2026-12-26-vnt2-integration.md` D2）。
///
/// rs-iot 只做编排壳层（薄委托 `vnt2_web` 本地管理 API），组网数据面全在
/// `vnt2_web`/`vnt-core`。默认关（`enabled=false`）零出网；存量 toml 无此段
/// 走 Default，序列化兼容。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Vnt2Config {
    /// 是否启用 vnt2 编排（默认 false）。
    pub enabled: bool,
    /// `vnt2_web` 管理面地址（默认 `127.0.0.1:19099`；**必须 loopback**——
    /// Bearer 是本机管理面凭据，非 loopback 探针 unavailable、动作 409）。
    pub web_addr: String,
    /// `vnt2_web` Bearer token（`secret:<ref>` 或字面值；绝不回显；loopback
    /// 无 token 部署可不配——对齐 vnt2_web 自身 `--auth-strict` 语义）。
    pub web_token: Option<String>,
    /// 编排目标实例（vnt2_web 配置文件名，如 `default.toml`；多实例 v0 只编排
    /// 一个，其余实例在面板只读可见）。
    pub instance: String,
    /// 探针周期秒（前端轮询参考；服务端不后台定时探测）。
    pub probe_secs: u64,
}

impl Default for Vnt2Config {
    fn default() -> Self {
        Self {
            enabled: false,
            web_addr: "127.0.0.1:19099".into(),
            web_token: None,
            instance: "default.toml".into(),
            probe_secs: 30,
        }
    }
}

/// 外部插件 bridge 配置（sidecarClient：进程外南向插件经 TCP 接入）。
///
/// `enable=false` 默认，现有部署零影响（不占端口、不起 acceptor）。
/// 跨机部署需显式改 `bind_host="0.0.0.0"`；同机用 loopback 最安全。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct BridgeConfig {
    /// 是否启用 bridge（监听端口接受外部插件连接）。
    pub enable: bool,
    /// 绑定地址。默认 `127.0.0.1`（同机，零局域网暴露）；跨机改 `0.0.0.0`。
    pub bind_host: String,
    /// 监听端口。默认 8781。
    pub port: u16,
    /// 心跳超时（秒）：外部插件超过该时长未发心跳则判失联。
    pub heartbeat_timeout_secs: u64,
    /// 接入握手超时（秒）：TCP 连接建立后多久内必须收到 Hello 帧。
    pub accept_hello_timeout_secs: u64,
    /// 最大并发外部连接数（防连接风暴/DoS；acceptor 用 Semaphore 限并发握手）。
    pub max_connections: usize,
}

impl Default for BridgeConfig {
    fn default() -> Self {
        Self {
            enable: false,
            bind_host: "127.0.0.1".into(),
            port: 8781,
            heartbeat_timeout_secs: DEFAULT_HEARTBEAT_TIMEOUT_SECS,
            accept_hello_timeout_secs: 10,
            max_connections: 512,
        }
    }
}

/// pipeline 数据面配置。
///
/// 阶段1 单 worker（bench 已证明够 50 万/秒）；阶段2 起用多 worker（auto/手动）。
//
// 注：用 `#[derive(Default)]` 而非文件内其他 Config 的 `impl Default`——
// `workers: 0 == usize::default()`，clippy `derivable_impls` 强制 derive（CI `-D warnings` 门槛）；
// 语义与手写 `impl Default { workers: 0 }` 字节等价。其他 Config 因字段需非默认值（port=6390 等）
// 无法 derive，故用 impl——本结构体例外。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PipelineConfig {
    /// worker 数。0 = auto(min(cpu,8))；阶段1 用 1，阶段2 起用 auto/手动。
    pub workers: usize,
}

/// Chronix compaction 策略。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HistoryCompactionStrategy {
    /// 纯 TWCS：按组内段数触发，合并整组。
    Twcs,
    /// 纯 size-tiered：只合并同一尺寸层，避免每轮重写整组历史。
    SizeTiered,
    /// TWCS 优先，剩余组走 size-tiered。
    #[default]
    Hybrid,
}

/// [history] 历史时序存储配置(L2 部署期开关;L1=Cargo feature,L3=TagProps.history)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryConfig {
    /// L2 部署期开关:false 时不初始化引擎、不创建 data_dir
    pub enabled: bool,
    /// Chronix 数据目录(独立于 lux data_dir;目录锁所在)
    pub data_dir: String,
    /// 引擎内存预算(MiB),D6
    pub memory_limit_mb: usize,
    /// memtable flush 阈值（占内存预算百分比；默认 10，范围 5..=30）。
    /// 调大可减少 flush 次数与 measurement 段数，但会增加单次 flush 与内存峰值。
    pub flush_threshold_percent: usize,
    /// Chronix 单段内 row group 的最大行数（默认 4096，范围 1..=65536）。
    ///
    /// 工业现场常见“一点位一 measurement、多设备共享”：同一 measurement
    /// 的 segment 含多台设备。较小的 row group 让每台设备的数据更容易
    /// 落在独立组内，查询按 devid 过滤时可跳过更多数据；代价是更多组元数据
    /// 与更多编码/压缩调用。4,096 行实测查询提升明显，写入损失仅为个位数百分比。
    pub row_group_size: usize,
    /// series 基数上限;0=自动档（固定 1,000,000，D7）
    pub cardinality_limit: usize,
    /// 保留期(天),D6
    pub retention_days: u64,
    /// WAL 同步:0=PerWrite 严格档,>0=PerBatch（D6）
    pub wal_sync_ms: u64,
    /// WAL 大小上限(MiB),D6
    pub wal_size_limit_mb: usize,
    /// 有界 channel 容量(try_send 满即丢+计数),D3
    pub channel_capacity: usize,
    /// 单写线程攒批行数上限,D3
    pub batch_max_rows: usize,
    /// 关停排空超时(秒;超时放弃,WAL 回放兜底),D10
    pub close_timeout_secs: u64,
    /// 写线程数(T14,10 万点压测)。1=单写线程(行为与现状完全一致,零回归);
    /// n>1 启用 N 写线程 series 亲和分片:同一 series(devid+tag)恒定路由到
    /// 同一 writer(稳定 hash),死区/lane/乱序状态机的单写者全序保持;每分片
    /// 独立有界 channel(容量 = channel_capacity÷N 向上取整)。压测建议 4
    pub writer_threads: usize,
    /// Chronix flush 并行度（默认 4）。
    pub flush_concurrency: usize,
    /// Chronix compaction 并行度（默认 4；目标档可配 8）。
    pub compaction_concurrency: usize,
    /// Chronix maintenance 轮询间隔秒（默认 60；只控制 compaction/retention
    /// 等周期任务，不再兼作 flush 时间触发）。
    pub maintenance_interval_secs: u64,
    /// 未 flush 数据的最长驻留秒数（默认 60；0=禁用时间触发）。
    ///
    /// 与 `maintenance_interval_secs` 独立：高写入档必须靠 memtable 阈值
    /// 触发大 flush，本键只负责低速率数据的兜底落盘。
    ///
    /// 注意：compaction 反压期间 aged flush 会让位，最长达本值的 10 倍
    /// 才强制落盘（默认 60s ⇒ 最坏 600s）。这段时间数据只在 WAL 里，
    /// 崩溃不丢，但重启回放量随之增长。
    pub max_unflushed_age_secs: u64,
    /// Chronix 时间分片秒数（默认随 retention 联动）。
    ///
    /// `None` = `retention_days` 的 1/60，夹在 1h..=1d；显式 `Some(v)` 时
    /// 不随 retention 变化，启动会打 WARN。范围 60..=86400 且不得超过
    /// retention。
    ///
    /// ⚠ 本值同时决定乱序容忍的**绝对时间窗**：引擎按 shard 个数计容忍，
    /// 窗口 = `shard_duration_secs × ooo_tolerance_shards`。默认 12h × 2
    /// = ±24h；若显式配成 60s，窗口缩成 ±2 分钟，离线设备补传会被拒。
    /// 缩短本值前先确认数据源的补传延迟。
    pub shard_duration_secs: Option<u64>,
    /// Chronix 单轮 compaction 时间预算秒（默认 30；0=不限）。
    pub compaction_pass_budget_secs: u64,
    /// Chronix 单轮 compaction 最多任务数（0=不限；默认 0）。
    ///
    /// 有界 pass 可避免 154 个 measurement 一次做完导致轮次长于 flush
    /// 周期；未处理任务由下一轮轮转接管。
    pub compaction_max_tasks_per_pass: usize,
    /// 同一 (shard, measurement) 触发 compaction 的活动段数阈值
    /// （默认 4，范围 2..=32）。封口 shard 的短期收尾阈值固定为 2，
    /// 该键只调整活动 shard 的阈值。
    pub compaction_count_trigger: usize,
    /// Chronix compaction 策略（默认 hybrid）。
    pub compaction_strategy: HistoryCompactionStrategy,
    /// 同一尺寸层触发 compaction 的段数（默认 4，范围 2..=32）。
    pub compaction_size_tier_threshold: usize,
    /// 单个 compaction 任务的**解码后输入**硬上限（默认 256 MiB；0=不限）。
    ///
    /// picker 以它的一半为切块软目标，且不会发出解码估计超过该值的任务；
    /// 相邻两段之和超限时判为终态、不再选中，由
    /// `compaction_unmergeable_pairs` 观测。executor 仍按实际解码字节复核，
    /// 估计失真时以 `InputTooLarge` 备忘兜底。
    pub compaction_max_input_bytes: usize,
    /// 单轮 compaction 的在途输入字节上限（引擎默认 2 GiB；0=不限）。
    ///
    /// 直接约束混跑期间的 compaction 瞬时工作集。口径是**解码后工作集估算**
    /// （`rows × (columns×8 + 156)`，引擎侧 `estimated_task_footprint_bytes`），
    /// **不是**输入的压缩后落盘大小——用压缩字节时一轮 707 MiB 的真实工作集
    /// 只读出 8 MiB，任何取值都触发不了截断，这个旋钮等于不存在（见计划 DEV-9）。
    /// 估算偏保守（高估实测约 1.6 倍）⇒ 只会略微提前切轮，不会放行超预算的轮次。
    /// 调低可压低 2h 长跑的 RSS 峰，代价是段数收敛变慢。
    pub compaction_max_inflight_bytes: usize,
    /// Chronix WAL group-commit 最长等待毫秒（0=立即；目标档 5）。
    pub wal_group_commit_delay_ms: u64,
    /// Chronix WAL group-sync 等待上限秒；缺省跟随 `query_timeout_secs`。
    ///
    /// 引擎默认 30s，远大于本服务的查询超时：磁盘卡死时写线程会挂到
    /// 上限才自升 leader。显式值必须 >0 且不大于 `query_timeout_secs`
    /// （后者为 0 表示不设查询超时，此时允许显式配置）。
    pub group_sync_timeout_secs: Option<u64>,
    /// Chronix 查询超时秒（0=不设超时）。
    pub query_timeout_secs: u64,
    /// Chronix 乱序 shard 容忍数（默认 2）。
    ///
    /// 单位是 shard 不是秒：绝对窗口 = `shard_duration_secs × 本值`。
    pub ooo_tolerance_shards: u32,
    /// Chronix 单查询并行度（0/1=Serial；默认 2）。
    pub query_parallelism: usize,
    /// 同时持有扫描流的查询上限（默认 8；0=不限）。
    ///
    /// 客户端连接数可以高于此值；超过上限的请求在 `query_timeout_secs`
    /// 内等待准入，仍无空位则返回可重试的查询超时/503。
    pub max_active_queries: usize,
    /// sysstatus history.health degrading 档阈值(Task B/#4,T17 配置化):
    /// 累计占比 dropped/(sent+dropped) **严格大于**此值转 degrading。
    /// (0,1] 且须 < [`Self::health_dropping_ratio`];默认 0.005(=T17 原常量,
    /// serde default 零漂移)。不支持 0 禁用(errors>0 降档独立于占比,
    /// 恒 ok 会掩盖错误面)
    pub health_degrading_ratio: f64,
    /// sysstatus history.health dropping 档阈值(Task B/#4,T17 配置化):
    /// 累计占比严格大于此值转 dropping(最高档优先)。(0,1];默认 0.05
    pub health_dropping_ratio: f64,
    /// 丢弃告警速率阈值(行/s,严格大于;Task B/#4,T18 配置化):与
    /// [`Self::alarm_drop_ratio`] 双条件均须满足才 fire。≥0;默认 10.0
    /// (=T18 原常量)。0 合法=只按占比判(小部署免速率门槛)
    pub alarm_drop_rate_per_sec: f64,
    /// 丢弃告警窗口占比阈值(严格大于;Task B/#4,T18 配置化):
    /// delta_dropped/(delta_dropped+delta_sent) > 此值。(0,1];默认 0.01
    pub alarm_drop_ratio: f64,
}

impl Default for HistoryConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            data_dir: "./data/history".into(),
            memory_limit_mb: 256,
            flush_threshold_percent: 10,
            row_group_size: 4_096,
            cardinality_limit: 0,
            retention_days: 30,
            wal_sync_ms: 500,
            wal_size_limit_mb: 1024,
            channel_capacity: 65536,
            batch_max_rows: 8192,
            close_timeout_secs: 15,
            writer_threads: 1,
            flush_concurrency: 4,
            compaction_concurrency: 4,
            maintenance_interval_secs: 60,
            max_unflushed_age_secs: 60,
            shard_duration_secs: None,
            compaction_pass_budget_secs: 30,
            compaction_max_tasks_per_pass: 0,
            compaction_count_trigger: 4,
            compaction_strategy: HistoryCompactionStrategy::Hybrid,
            compaction_size_tier_threshold: 4,
            compaction_max_input_bytes: 256 * 1024 * 1024,
            compaction_max_inflight_bytes: 2 * 1024 * 1024 * 1024,
            wal_group_commit_delay_ms: 0,
            group_sync_timeout_secs: None,
            query_timeout_secs: 8,
            ooo_tolerance_shards: 2,
            query_parallelism: 2,
            max_active_queries: 8,
            // Task B/#4：默认值 = T17/T18 原硬编码常量（serde default 零漂移）
            health_degrading_ratio: 0.005,
            health_dropping_ratio: 0.05,
            alarm_drop_rate_per_sec: 10.0,
            alarm_drop_ratio: 0.01,
        }
    }
}

impl HistoryConfig {
    /// 实际传给 Chronix 的 group-sync 超时秒。
    ///
    /// 未显式配置时与查询超时一致；查询超时关闭（0）时退回引擎的 30s
    /// 保守默认，避免“无上限”变成写线程永远等待。
    #[must_use]
    pub fn effective_group_sync_timeout_secs(&self) -> u64 {
        self.group_sync_timeout_secs
            .unwrap_or(if self.query_timeout_secs == 0 {
                30
            } else {
                self.query_timeout_secs
            })
    }

    /// 实际传给 Chronix 的 shard 长度秒数。
    ///
    /// 未显式配置时按 `retention_days / 60` 联动（30d→12h、1d→1h），
    /// 并夹在 1h..=1d；显式配置值原样返回，由 [`Self::validate`] 检查边界。
    #[must_use]
    pub fn effective_shard_duration_secs(&self) -> u64 {
        self.shard_duration_secs.unwrap_or_else(|| {
            self.retention_days
                .saturating_mul(86_400)
                .saturating_div(60)
                .clamp(3_600, 86_400)
        })
    }

    /// 边界校验（H4）：enabled=true 时引擎组装前置检查，非法配置在
    /// `maybe_init` 入口走既有 init_failed Err 通道（error! + 引擎 None +
    /// /history 503 + 主程序继续），不以巨值乘法路径硬闯组装。上限取值的
    /// 依据：MiB→字节/天→秒换算在上限内不可能溢出（`ChronixEngine::open` 的
    /// saturating 乘法是校验之外的双保险）。`wal_sync_ms`/`close_timeout_secs`
    /// 不设限——0 有合法语义（PerAppend 严格档 / 立即放弃等待）。
    pub fn validate(&self) -> Result<(), String> {
        if self.memory_limit_mb < 1 || self.memory_limit_mb > 1 << 20 {
            return Err(format!(
                "memory_limit_mb 必须在 1..={} MiB，实际 {}",
                1 << 20,
                self.memory_limit_mb
            ));
        }
        if self.flush_threshold_percent < 5 || self.flush_threshold_percent > 30 {
            return Err(format!(
                "flush_threshold_percent 必须在 5..=30，实际 {}",
                self.flush_threshold_percent
            ));
        }
        if self.row_group_size < 1 || self.row_group_size > 65_536 {
            return Err(format!(
                "row_group_size 必须在 1..=65536，实际 {}",
                self.row_group_size
            ));
        }
        if self.wal_size_limit_mb < 1 || self.wal_size_limit_mb > 1 << 20 {
            return Err(format!(
                "wal_size_limit_mb 必须在 1..={} MiB，实际 {}",
                1 << 20,
                self.wal_size_limit_mb
            ));
        }
        if self.retention_days < 1 || self.retention_days > 36_500 {
            return Err(format!(
                "retention_days 必须在 1..=36500 天，实际 {}",
                self.retention_days
            ));
        }
        if self.channel_capacity < 1 || self.channel_capacity > 1 << 24 {
            return Err(format!(
                "channel_capacity 必须在 1..={}，实际 {}",
                1 << 24,
                self.channel_capacity
            ));
        }
        if self.batch_max_rows < 1 || self.batch_max_rows > 1 << 20 {
            return Err(format!(
                "batch_max_rows 必须在 1..={}，实际 {}",
                1 << 20,
                self.batch_max_rows
            ));
        }
        if self.cardinality_limit > 1 << 24 {
            return Err(format!(
                "cardinality_limit 必须在 0..={}（0=自动档 1,000,000），实际 {}",
                1 << 24,
                self.cardinality_limit
            ));
        }
        if self.data_dir.is_empty() {
            return Err("data_dir 不能为空".to_string());
        }
        // T14：writer_threads 下界 1（单写线程，0 无 auto 语义）；上界 64——
        // 每线程 8MiB 栈，64×8MiB=512MiB 已是荒谬配置，显式拒绝防误配
        if self.writer_threads < 1 || self.writer_threads > 64 {
            return Err(format!(
                "writer_threads 必须在 1..=64（1=单写线程零回归），实际 {}",
                self.writer_threads
            ));
        }
        if self.flush_concurrency < 1 || self.flush_concurrency > 1_024 {
            return Err(format!(
                "flush_concurrency 必须在 1..=1024，实际 {}",
                self.flush_concurrency
            ));
        }
        if self.compaction_concurrency < 1 || self.compaction_concurrency > 1_024 {
            return Err(format!(
                "compaction_concurrency 必须在 1..=1024，实际 {}",
                self.compaction_concurrency
            ));
        }
        if self.compaction_count_trigger < 2 || self.compaction_count_trigger > 32 {
            return Err(format!(
                "compaction_count_trigger 必须在 2..=32，实际 {}",
                self.compaction_count_trigger
            ));
        }
        if self.compaction_size_tier_threshold < 2 || self.compaction_size_tier_threshold > 32 {
            return Err(format!(
                "compaction_size_tier_threshold 必须在 2..=32，实际 {}",
                self.compaction_size_tier_threshold
            ));
        }
        if self.maintenance_interval_secs < 1 || self.maintenance_interval_secs > 3_600 {
            return Err(format!(
                "maintenance_interval_secs 必须在 1..=3600，实际 {}",
                self.maintenance_interval_secs
            ));
        }
        if self.max_unflushed_age_secs > 3_600 {
            return Err(format!(
                "max_unflushed_age_secs 必须在 0..=3600（0=禁用），实际 {}",
                self.max_unflushed_age_secs
            ));
        }
        if let Some(shard_duration_secs) = self.shard_duration_secs {
            if !(60..=86_400).contains(&shard_duration_secs) {
                return Err(format!(
                    "shard_duration_secs 必须在 60..=86400，实际 {shard_duration_secs}"
                ));
            }
            let retention_secs = self.retention_days.saturating_mul(86_400);
            if shard_duration_secs > retention_secs {
                return Err(format!(
                    "shard_duration_secs ({shard_duration_secs}) 不得大于 retention_days 对应秒数 ({retention_secs})"
                ));
            }
        }
        if self.compaction_pass_budget_secs > 3_600 {
            return Err(format!(
                "compaction_pass_budget_secs 必须在 0..=3600，实际 {}",
                self.compaction_pass_budget_secs
            ));
        }
        if self.wal_group_commit_delay_ms > 1_000 {
            return Err(format!(
                "wal_group_commit_delay_ms 必须在 0..=1000，实际 {}",
                self.wal_group_commit_delay_ms
            ));
        }
        if self.query_timeout_secs > 3_600 {
            return Err(format!(
                "query_timeout_secs 必须在 0..=3600，实际 {}",
                self.query_timeout_secs
            ));
        }
        if let Some(timeout) = self.group_sync_timeout_secs {
            if timeout == 0 {
                return Err("group_sync_timeout_secs 必须 >0".to_string());
            }
            if self.query_timeout_secs > 0 && timeout > self.query_timeout_secs {
                return Err(format!(
                    "group_sync_timeout_secs ({timeout}) 不得大于 query_timeout_secs ({})",
                    self.query_timeout_secs
                ));
            }
        }
        if self.ooo_tolerance_shards > 64 {
            return Err(format!(
                "ooo_tolerance_shards 必须在 0..=64，实际 {}",
                self.ooo_tolerance_shards
            ));
        }
        if self.query_parallelism > 64 {
            return Err(format!(
                "query_parallelism 必须在 0..=64，实际 {}",
                self.query_parallelism
            ));
        }
        if self.compaction_max_tasks_per_pass > 4096 {
            return Err(format!(
                "compaction_max_tasks_per_pass 必须在 0..=4096，实际 {}",
                self.compaction_max_tasks_per_pass
            ));
        }
        if self.max_active_queries > 64 {
            return Err(format!(
                "max_active_queries 必须在 0..=64，实际 {}",
                self.max_active_queries
            ));
        }
        // Task B/#4（阈值配置化）：health 两键 (0,1] 且 degrading < dropping
        // （档位有序——相等会使三档退化为两档，拒绝）；alarm rate ≥ 0
        // （0 合法=只按占比判）、ratio (0,1]。均不支持 0 禁用判档（errors>0
        // 降档独立于占比，恒 ok 会掩盖错误面）
        if self.health_degrading_ratio <= 0.0 || self.health_degrading_ratio > 1.0 {
            return Err(format!(
                "health_degrading_ratio 必须在 (0, 1]，实际 {}",
                self.health_degrading_ratio
            ));
        }
        if self.health_dropping_ratio <= 0.0 || self.health_dropping_ratio > 1.0 {
            return Err(format!(
                "health_dropping_ratio 必须在 (0, 1]，实际 {}",
                self.health_dropping_ratio
            ));
        }
        if self.health_degrading_ratio >= self.health_dropping_ratio {
            return Err(format!(
                "health_degrading_ratio ({}) 必须小于 health_dropping_ratio ({})（档位有序）",
                self.health_degrading_ratio, self.health_dropping_ratio
            ));
        }
        if self.alarm_drop_rate_per_sec < 0.0 {
            return Err(format!(
                "alarm_drop_rate_per_sec 必须 ≥ 0（0=只按占比判），实际 {}",
                self.alarm_drop_rate_per_sec
            ));
        }
        if self.alarm_drop_ratio <= 0.0 || self.alarm_drop_ratio > 1.0 {
            return Err(format!(
                "alarm_drop_ratio 必须在 (0, 1]，实际 {}",
                self.alarm_drop_ratio
            ));
        }
        Ok(())
    }
}

/// [rtdata] 实时数据订阅读源实现选型（P8）。
///
/// serde 线上名小写：`sub_impl = "ksub" | "poll"`。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SubImpl {
    /// lux `ksubscribe("rtdata:*")` key 事件驱动（缺省）：watcher 常驻维护
    /// per-devid 版本表，订阅连接按脏集精准 HGETALL（P7/P9）。
    #[default]
    Ksub,
    /// 每 tick 轮询 `read_scope`（原实现，显式回退开关）：watcher 不启动，
    /// lux 无订阅者零开销承诺保持（P8）。
    Poll,
}

/// [rtdata] 实时数据订阅配置（订阅升级 Phase 2，P8）。
///
/// 缺省 `sub_impl = "ksub"`——默认开，否则功能成暗线；回退 poll 仅需显式
/// 配置一个键（`sub_impl = "poll"`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RtdataConfig {
    /// 订阅读源实现（ksub 事件驱动 / poll 轮询）。
    pub sub_impl: SubImpl,
    /// rtdata 内存 runtime 的最大内存预算（MiB，默认 512）。
    ///
    /// 必须为 1..=1_048_576；超限时拒绝写入并保留已有值，避免静默淘汰最新值。
    pub max_memory_mb: usize,
}

impl Default for RtdataConfig {
    fn default() -> Self {
        Self {
            sub_impl: SubImpl::Ksub,
            max_memory_mb: DEFAULT_RTDATA_MAX_MEMORY_MB,
        }
    }
}

impl RtdataConfig {
    /// 边界校验：`max_memory_mb` 必须为 1..=`1 << 20` MiB。
    ///
    /// 0 会关闭 lux eviction（重新变成无上限），超大值可能在字节换算或运行期失控，
    /// 二者均在加载期拒绝。
    pub fn validate(&self) -> Result<(), String> {
        if self.max_memory_mb < 1 || self.max_memory_mb > RTDATA_MAX_MEMORY_MB_LIMIT {
            return Err(format!(
                "rtdata.max_memory_mb 必须在 1..={} MiB，实际 {}",
                RTDATA_MAX_MEMORY_MB_LIMIT, self.max_memory_mb
            ));
        }
        Ok(())
    }
}

/// 日志配置。终端输出始终开启；`dir` 非空时额外写文件（daily 轮转 + 保留期清理）。
///
/// - `dir` 默认 `./logs`（开箱即落盘，修复 scenario-gap §3 🔴 P0）；显式 `dir=""` 关闭文件层。
/// - `max_days`/`max_size_mb` 控制保留期清理（M3，见 `lib::purge_old_logs`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LogConfig {
    /// 日志文件目录。空 = 仅终端；非空（如 `./logs`）= 额外写文件。
    pub dir: String,
    /// 日志级别（仅当未设 `RUST_LOG` 时作为缺省；`RUST_LOG` 优先）。
    pub level: String,
    /// 按文件名日期保留最近 N 天（0 = 不按天删）。
    pub max_days: u64,
    /// 目录总大小上限（MB）；0 = 不限，>0 时按最旧优先删直到低于阈值。
    pub max_size_mb: u64,
    /// 日志 ring buffer 容量（P1 子系统 3，默认 2000）。内存快照最近 N 条供 API 查询。
    pub ring_buffer_capacity: usize,
}

impl Default for LogConfig {
    fn default() -> Self {
        Self {
            dir: "./logs".into(),
            level: "info".into(),
            max_days: 7,
            max_size_mb: 0,
            ring_buffer_capacity: 2000,
        }
    }
}

/// 可热替换的生效配置句柄（读零拷贝：只克隆内部 Arc）。
///
/// 写回成功后用 [`store`] 热替换；所有 `AppState::config()` 读取立即看到新值。
pub type SharedConfig = std::sync::Arc<std::sync::RwLock<std::sync::Arc<AppConfig>>>;

/// 把配置包成可热替换句柄。
#[must_use]
pub fn shared(cfg: AppConfig) -> SharedConfig {
    std::sync::Arc::new(std::sync::RwLock::new(std::sync::Arc::new(cfg)))
}

/// 读取当前生效配置快照（读锁只取 Arc，不克隆整份配置）。
#[must_use]
pub fn load(handle: &SharedConfig) -> std::sync::Arc<AppConfig> {
    handle
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// 热替换当前生效配置。
pub fn store(handle: &SharedConfig, cfg: AppConfig) {
    *handle
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = std::sync::Arc::new(cfg);
}

impl AppConfig {
    /// 原子写回配置文件（同目录临时文件 + rename）。
    ///
    /// 注意：会以完整配置重写文件（原文件注释/排版不保留）。
    ///
    /// # Errors
    /// 序列化或文件写入/改名失败时返回 [`RsIotError::Config`]。
    pub fn save_to_path(&self, path: &Path) -> Result<(), RsIotError> {
        let body = toml::to_string_pretty(self)
            .map_err(|e| RsIotError::Config(format!("serialize config: {e}")))?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, body)
            .map_err(|e| RsIotError::Config(format!("write config {}: {e}", tmp.display())))?;
        std::fs::rename(&tmp, path)
            .map_err(|e| RsIotError::Config(format!("rename config {}: {e}", path.display())))?;
        Ok(())
    }
}

impl AppConfig {
    /// 加载配置文件；路径为 None 或文件不存在时返回默认配置。
    pub fn load_or_default(path: Option<&Path>) -> Result<Self, RsIotError> {
        match path {
            Some(p) if p.exists() => {
                let s = std::fs::read_to_string(p)
                    .map_err(|e| RsIotError::Config(format!("read config {}: {e}", p.display())))?;
                let mut cfg: AppConfig = toml::from_str(&s).map_err(|e| {
                    RsIotError::Config(format!("parse config {}: {e}", p.display()))
                })?;
                cfg.meta.sanitize();
                cfg.normalize_catalog_urls();
                // H-4（2026-11-01 审查）：bridge 零值钳制——max_connections=0 会让
                // Semaphore::new(0) 全部握手永久等待（bridge 静默瘫痪）；
                // accept_hello_timeout_secs=0 会让每个握手立即超时（fail-closed 全拒）。
                cfg.bridge.max_connections = cfg.bridge.max_connections.max(1);
                cfg.bridge.accept_hello_timeout_secs = cfg.bridge.accept_hello_timeout_secs.max(1);
                cfg.rtdata.validate().map_err(RsIotError::Config)?;
                Ok(cfg)
            }
            _ => Ok(Self::default()),
        }
    }

    /// 市场地址归一：空串 = 显式禁用（`None`）；其余去首尾空白。
    ///
    /// 必须在**每个**构造/写回入口调用（`load_or_default`、`PUT /api/v1/config`）：
    /// serde 对 `Option` 字段缺失/null/空串三种形态各有内建处理，用
    /// `deserialize_with` 拦不全。
    pub fn normalize_catalog_urls(&mut self) {
        self.lua_package_catalog_url = self
            .lua_package_catalog_url
            .take()
            .and_then(|value| trim_non_empty(&value));
        self.devmodel_catalog_url = self
            .devmodel_catalog_url
            .take()
            .and_then(|value| trim_non_empty(&value));
    }
}

fn trim_non_empty(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// [meta] 画面/主题文档版本管理配置（P0，design 2026-10-30-screen-versioning §5.1）。
///
/// 版本键族 `sv:{kind}:{id}:{seq|meta|v:{seq}}` 的治理参数：正文 TTL 自动淘汰
/// 旧版本（无删除代码），容量上限触发紧缩（保留最新 cap 条）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MetaConfig {
    /// 版本正文 TTL 秒（`sv:...:v:{seq}` SETEX）。默认 30 天；0 视为默认
    /// （sanitize 钳制——TTL 无"永不过期"档，防 AI 高频写画面无限累积）。
    pub versions_ttl_secs: u64,
    /// 每画面保留版本数上限。紧缩触发线 HLEN > 2×cap，触发后按 seq 降序保留
    /// 最新 cap 条且正文仍在的条目。钳制 1..=500（sanitize）。
    pub versions_cap: usize,
}

impl Default for MetaConfig {
    fn default() -> Self {
        Self {
            versions_ttl_secs: 2_592_000,
            versions_cap: 50,
        }
    }
}

impl MetaConfig {
    /// 加载期钳制（对齐深度审查对配置键的护栏要求）：ttl 0 → 默认 30 天；
    /// cap 钳 1..=500（0/超大值静默回合法域，不 fail 启动——meta 是治理面
    /// 而非安全面，激进拒绝不划算）。
    pub fn sanitize(&mut self) {
        if self.versions_ttl_secs == 0 {
            self.versions_ttl_secs = 2_592_000;
        }
        self.versions_cap = self.versions_cap.clamp(1, 500);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_config_default_enables_file_logging() {
        let c = LogConfig::default();
        // 默认落盘 ./logs（修复 scenario-gap §3 🔴 P0「默认未启用文件日志」）
        assert_eq!(c.dir, "./logs");
        assert_eq!(c.level, "info");
        assert_eq!(c.max_days, 7);
        assert_eq!(c.max_size_mb, 0);
    }

    #[test]
    fn log_config_toml_default_section() {
        // 无 [log] section 的 toml → Default（dir=./logs）
        let toml = "";
        let cfg: AppConfig = toml::from_str(toml).expect("parse");
        assert_eq!(cfg.log.dir, "./logs");
        assert_eq!(cfg.log.max_days, 7);
    }

    #[test]
    fn log_config_empty_dir_disables_file_layer() {
        // 显式 dir="" 关闭文件层（保留逃生口）；同时锁 partial-default 契约：
        // 用户只设 dir，其余字段仍走 Default
        let toml = "[log]\ndir = \"\"\n";
        let cfg: AppConfig = toml::from_str(toml).expect("parse");
        assert_eq!(cfg.log.dir, "");
        assert_eq!(cfg.log.max_days, 7);
        assert_eq!(cfg.log.max_size_mb, 0);
    }

    #[test]
    fn log_config_ring_buffer_capacity_default() {
        // 缺字段走 Default 2000（struct-level #[serde(default)] 委托 Default impl）
        let cfg: LogConfig = toml::from_str(r#"level = "info""#).unwrap();
        assert_eq!(cfg.ring_buffer_capacity, 2000);
    }

    #[test]
    fn log_config_ring_buffer_capacity_explicit() {
        // 显式值覆盖默认
        let cfg: LogConfig = toml::from_str(
            r#"level = "info"
ring_buffer_capacity = 500"#,
        )
        .unwrap();
        assert_eq!(cfg.ring_buffer_capacity, 500);
    }

    #[test]
    fn pipeline_config_default_auto() {
        // 缺 [pipeline] section → Default(workers=0=auto);阶段1 单 worker 由 Task 7 的 auto_workers 把 0 转 1
        let cfg: AppConfig = toml::from_str("").unwrap();
        assert_eq!(cfg.pipeline.workers, 0, "默认 0=auto");
    }

    #[test]
    fn pipeline_config_workers_explicit() {
        // 显式 [pipeline] workers=N 覆盖默认;锁 partial-default 契约:用户只设 workers,缺字段仍走 Default
        let cfg: AppConfig = toml::from_str("[pipeline]\nworkers = 4").unwrap();
        assert_eq!(cfg.pipeline.workers, 4);
    }

    #[test]
    fn lua_stdlib_upstream_default_and_override() {
        // 缺省官方源占位（T13 建置）；内网镜像改此键切换（§3.6 D2）
        let cfg: AppConfig = toml::from_str("").unwrap();
        assert_eq!(cfg.lua_stdlib_upstream, "https://rsiot.github.io/lualib/");
        let cfg: AppConfig =
            toml::from_str(r#"lua_stdlib_upstream = "http://mirror.local/lualib/""#).unwrap();
        assert_eq!(cfg.lua_stdlib_upstream, "http://mirror.local/lualib/");
    }

    /// §3.3 pin 策略（阶段 A 审查修复：默认锁定语义落地）：缺省 None（回落锁定
    /// 本地已装版本，由 sync 端点解析）；显式配置即持久化锁定。
    #[test]
    fn lua_stdlib_pin_default_and_override() {
        let cfg: AppConfig = toml::from_str("").unwrap();
        assert_eq!(cfg.lua_stdlib_pin, None, "缺省不配置（锁定本地已装版本）");
        let cfg: AppConfig = toml::from_str(r#"lua_stdlib_pin = "1.2.0""#).unwrap();
        assert_eq!(cfg.lua_stdlib_pin.as_deref(), Some("1.2.0"));
    }

    #[test]
    fn lua_package_config_defaults_and_override() {
        let cfg: AppConfig = toml::from_str("").unwrap();
        assert_eq!(cfg.lua_scripts_root, "scripts");
        assert_eq!(
            cfg.lua_package_catalog_url.as_deref(),
            Some(OFFICIAL_LUA_CATALOG_URL),
            "script market must work out of the box"
        );
        assert_eq!(cfg.lua_package_catalog_token, None);
        assert!(cfg.lua_package_verify_keys.is_empty());
        assert_eq!(cfg.lua_package_cache_versions, 3);

        let cfg: AppConfig = toml::from_str(
            r#"
lua_scripts_root = "/srv/rs-iot/scripts"
lua_package_catalog_url = "https://hub.example/catalog"
lua_package_catalog_token = "t"
lua_package_verify_keys = ["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"]
lua_package_cache_versions = 5
"#,
        )
        .unwrap();
        assert_eq!(cfg.lua_scripts_root, "/srv/rs-iot/scripts");
        assert_eq!(
            cfg.lua_package_catalog_url.as_deref(),
            Some("https://hub.example/catalog")
        );
        assert_eq!(cfg.lua_package_verify_keys.len(), 1);
        assert_eq!(cfg.lua_package_cache_versions, 5);
    }

    /// 空串 = 显式禁用市场（离线盒不连外网）；`None` 不再出现。
    #[test]
    fn catalog_urls_can_be_explicitly_disabled_with_empty_string() {
        let mut cfg: AppConfig = toml::from_str(
            r#"
lua_package_catalog_url = ""
devmodel_catalog_url = ""
"#,
        )
        .unwrap();
        cfg.normalize_catalog_urls();
        assert_eq!(cfg.lua_package_catalog_url, None);
        assert_eq!(cfg.devmodel_catalog_url, None);
        // 文件里的纯空白也视为禁用（与 PUT 的严格空串口径不同：文件是人手编辑的）
        let mut cfg: AppConfig = toml::from_str(r#"devmodel_catalog_url = "   ""#).unwrap();
        cfg.normalize_catalog_urls();
        assert_eq!(cfg.devmodel_catalog_url, None);
    }

    #[test]
    fn devmodel_projection_default_and_override() {
        let cfg: AppConfig = toml::from_str("").unwrap();
        assert_eq!(
            cfg.devmodel_catalog_url.as_deref(),
            Some(OFFICIAL_DEVMODEL_CATALOG_URL),
            "device model market must work out of the box"
        );
        assert_eq!(cfg.devmodel_projection, "rs-iot-edge@3");

        let cfg: AppConfig = toml::from_str(r#"devmodel_projection = "rs-iot-edge@4""#).unwrap();
        assert_eq!(cfg.devmodel_projection, "rs-iot-edge@4");
    }

    /// `[networking]` 默认关 + 缺省值；存量 toml 无该段照常解析（零变化）。
    #[test]
    fn networking_default_off_and_override() {
        let cfg: AppConfig = toml::from_str("").unwrap();
        assert!(!cfg.networking.enabled, "默认关");
        assert_eq!(cfg.networking.server_url, None);
        assert_eq!(cfg.networking.client_rest, "127.0.0.1:59870");
        assert_eq!(cfg.networking.target, "127.0.0.1:20000");
        assert_eq!(cfg.networking.runtime_mode, "delegated");

        let cfg: AppConfig = toml::from_str(
            r#"[networking]
enabled = true
server_url = "https://mole.example"
client_id = "gw-001"
server_token = "secret:mole_token"
mapping_name = "iot"
"#,
        )
        .unwrap();
        assert!(cfg.networking.enabled);
        assert_eq!(
            cfg.networking.server_url.as_deref(),
            Some("https://mole.example")
        );
        assert_eq!(cfg.networking.client_id.as_deref(), Some("gw-001"));
        assert_eq!(
            cfg.networking.server_token.as_deref(),
            Some("secret:mole_token")
        );
        assert_eq!(cfg.networking.mapping_name, "iot");
        assert_eq!(cfg.networking.probe_secs, 30, "未设字段走默认");
    }

    /// EventBus 容量配置化（C 阶段 T2 / R6）：缺省 256，显式配置覆盖。
    #[test]
    fn event_bus_capacity_default_and_override() {
        let cfg: AppConfig = toml::from_str("").unwrap();
        assert_eq!(cfg.event_bus_capacity, 256, "默认容量 256（对标 hub）");
        let cfg: AppConfig = toml::from_str("event_bus_capacity = 1024").unwrap();
        assert_eq!(cfg.event_bus_capacity, 1024);
    }

    /// hwid 部署期覆盖键（self-monitor 计划 T1）：缺省空串 = 启动时按硬件自动生成。
    #[test]
    fn hwid_default_empty() {
        let cfg: AppConfig = toml::from_str("").unwrap();
        assert_eq!(cfg.hwid, "", "缺省空串=启动时按硬件自动生成");
    }

    /// hwid 部署期覆盖键：显式配置即部署期指定（多网关接同一平台时规避同型号 CPU 撞号）。
    #[test]
    fn hwid_toml_override() {
        let cfg: AppConfig = toml::from_str(r#"hwid = "custom-gw-001""#).unwrap();
        assert_eq!(cfg.hwid, "custom-gw-001");
    }

    /// [lux] password（D-LUX-1）：缺省空串——loopback 单机信任模型无需密码；
    /// 非 loopback 绑定时启动校验（`db::validate_lux_bind`）强制要求非空。
    #[test]
    fn lux_password_default_empty() {
        let cfg: AppConfig = toml::from_str("").unwrap();
        assert_eq!(cfg.lux.password, "", "缺省空串=loopback 无密码单机信任模型");
    }

    /// [lux] password：显式配置覆盖；锁 partial-default 契约（只设 password 其余仍默认）。
    #[test]
    fn lux_password_toml_override() {
        let cfg: AppConfig = toml::from_str(
            r#"[lux]
password = "s3cret""#,
        )
        .unwrap();
        assert_eq!(cfg.lux.password, "s3cret");
        assert_eq!(
            cfg.lux.port, 6390,
            "只设 password，其余 lux 字段仍走 Default"
        );
    }

    /// [history] 默认值（L2 部署期开关默认关：false 时不初始化引擎、不创建
    /// data_dir，现有部署零影响）。
    #[test]
    fn history_config_default_off() {
        let h = AppConfig::default().history;
        assert!(!h.enabled, "L2 默认关：历史写路径零影响");
        assert_eq!(h.data_dir, "./data/history");
        assert_eq!(h.memory_limit_mb, 256);
        assert_eq!(h.flush_threshold_percent, 10);
        assert_eq!(h.cardinality_limit, 0, "0=自动档固定 1,000,000");
        assert_eq!(h.retention_days, 30);
        assert_eq!(h.wal_sync_ms, 500);
        assert_eq!(h.wal_size_limit_mb, 1024);
        assert_eq!(h.channel_capacity, 65536);
        assert_eq!(h.batch_max_rows, 8192);
        assert_eq!(h.close_timeout_secs, 15);
        assert_eq!(h.writer_threads, 1);
        assert_eq!(h.flush_concurrency, 4);
        assert_eq!(h.compaction_concurrency, 4);
        assert_eq!(h.maintenance_interval_secs, 60);
        assert_eq!(h.max_unflushed_age_secs, 60);
        assert_eq!(h.shard_duration_secs, None, "默认随 retention 联动");
        assert_eq!(h.effective_shard_duration_secs(), 12 * 3_600);
        assert_eq!(h.compaction_pass_budget_secs, 30);
        assert_eq!(h.compaction_count_trigger, 4);
        assert_eq!(
            h.compaction_max_input_bytes,
            256 * 1024 * 1024,
            "单任务输入上限走引擎默认 256 MiB"
        );
        assert_eq!(
            h.compaction_max_inflight_bytes,
            2 * 1024 * 1024 * 1024,
            "单轮在途上限走引擎默认 2 GiB"
        );
        assert_eq!(h.compaction_strategy, HistoryCompactionStrategy::Hybrid);
        assert_eq!(h.compaction_size_tier_threshold, 4);
        assert_eq!(h.wal_group_commit_delay_ms, 0);
        assert_eq!(h.group_sync_timeout_secs, None);
        assert_eq!(
            h.effective_group_sync_timeout_secs(),
            8,
            "缺省 group-sync 上限跟随 query_timeout_secs"
        );
        assert_eq!(h.query_timeout_secs, 8);
        assert_eq!(h.ooo_tolerance_shards, 2);
        assert_eq!(h.query_parallelism, 2);
        assert_eq!(h.max_active_queries, 8);
    }

    /// [history] 完整节显式配置：每字段给非默认值，解析后逐字段覆盖默认。
    #[test]
    fn history_config_toml_explicit() {
        let cfg: AppConfig = toml::from_str(
            r#"[history]
enabled = true
data_dir = "/var/rs-iot/history"
memory_limit_mb = 512
flush_threshold_percent = 20
cardinality_limit = 10000
retention_days = 90
wal_sync_ms = 0
wal_size_limit_mb = 2048
channel_capacity = 1024
batch_max_rows = 4096
close_timeout_secs = 30
writer_threads = 4
flush_concurrency = 8
compaction_concurrency = 8
maintenance_interval_secs = 30
max_unflushed_age_secs = 45
shard_duration_secs = 7200
row_group_size = 8192
compaction_pass_budget_secs = 120
compaction_count_trigger = 2
wal_group_commit_delay_ms = 5
group_sync_timeout_secs = 5
query_timeout_secs = 12
ooo_tolerance_shards = 3
query_parallelism = 1
max_active_queries = 16"#,
        )
        .unwrap();
        let h = cfg.history;
        assert!(h.enabled);
        assert_eq!(h.data_dir, "/var/rs-iot/history");
        assert_eq!(h.memory_limit_mb, 512);
        assert_eq!(h.flush_threshold_percent, 20);
        assert_eq!(h.cardinality_limit, 10000);
        assert_eq!(h.retention_days, 90);
        assert_eq!(h.wal_sync_ms, 0, "0=PerAppend 严格档");
        assert_eq!(h.wal_size_limit_mb, 2048);
        assert_eq!(h.channel_capacity, 1024);
        assert_eq!(h.batch_max_rows, 4096);
        assert_eq!(h.close_timeout_secs, 30);
        // writer_threads 显式 4 覆盖默认 1（N 写线程 series 亲和分片）
        assert_eq!(h.writer_threads, 4);
        assert_eq!(h.flush_concurrency, 8);
        assert_eq!(h.compaction_concurrency, 8);
        assert_eq!(h.maintenance_interval_secs, 30);
        assert_eq!(h.max_unflushed_age_secs, 45);
        assert_eq!(h.shard_duration_secs, Some(7_200));
        assert_eq!(h.row_group_size, 8_192);
        assert_eq!(h.compaction_pass_budget_secs, 120);
        assert_eq!(h.compaction_count_trigger, 2);
        assert_eq!(h.wal_group_commit_delay_ms, 5);
        assert_eq!(h.group_sync_timeout_secs, Some(5));
        assert_eq!(h.query_timeout_secs, 12);
        assert_eq!(h.ooo_tolerance_shards, 3);
        assert_eq!(h.query_parallelism, 1);
        assert_eq!(h.max_active_queries, 16);
    }

    /// 无 [history] 节（有最小其他内容）：解析成功，history 走 Default
    /// （缺字段容错是既有约定）。
    #[test]
    fn history_config_missing_section() {
        let cfg: AppConfig = toml::from_str("[pipeline]\nworkers = 2\n").unwrap();
        assert!(
            !cfg.history.enabled,
            "无 [history] 节走 Default（enabled=false）"
        );
    }

    /// [history] partial-default 契约：只设 enabled=true，其余字段仍走 Default。
    #[test]
    fn history_config_partial() {
        let cfg: AppConfig = toml::from_str("[history]\nenabled = true\n").unwrap();
        let h = cfg.history;
        assert!(h.enabled);
        assert_eq!(h.data_dir, "./data/history");
        assert_eq!(h.memory_limit_mb, 256);
        assert_eq!(h.flush_threshold_percent, 10);
        assert_eq!(h.cardinality_limit, 0);
        assert_eq!(h.retention_days, 30);
        assert_eq!(h.wal_sync_ms, 500);
        assert_eq!(h.wal_size_limit_mb, 1024);
        assert_eq!(h.channel_capacity, 65536);
        assert_eq!(h.batch_max_rows, 8192);
        assert_eq!(h.close_timeout_secs, 15);
        // T14：writer_threads 缺省走 Default 1（单写线程，行为与现状一致）
        assert_eq!(h.writer_threads, 1);
        assert_eq!(h.max_unflushed_age_secs, 60);
        assert_eq!(h.shard_duration_secs, None);
        assert_eq!(h.row_group_size, 4_096);
        assert_eq!(h.effective_shard_duration_secs(), 12 * 3_600);
    }

    /// 批 A：未显式配置 shard 长度时按 retention/60 联动，夹在 1h..=1d；
    /// 显式配置后不联动，但仍须通过范围与 retention 上界校验。
    #[test]
    fn history_config_shard_duration_follows_retention() {
        let mut c = HistoryConfig {
            retention_days: 30,
            ..HistoryConfig::default()
        };
        assert_eq!(c.effective_shard_duration_secs(), 12 * 3_600);

        c.retention_days = 1;
        assert_eq!(c.effective_shard_duration_secs(), 3_600, "下限 1h");

        c.retention_days = 90;
        assert_eq!(c.effective_shard_duration_secs(), 86_400, "上限 1d");

        c.retention_days = 30;
        c.shard_duration_secs = Some(60);
        assert_eq!(c.effective_shard_duration_secs(), 60, "显式值不联动");
        assert_eq!(c.validate(), Ok(()), "60s 在允许范围内且小于 retention");
    }

    /// Task B/#4：健康档位/告警阈值四键 roundtrip——显式配置覆盖默认；
    /// 缺省四键走 Default **零漂移**（与 T17/T18 硬编码常量一致：
    /// 0.005 / 0.05 / 10.0 / 0.01）。
    #[test]
    fn history_config_threshold_keys_roundtrip() {
        let cfg: AppConfig = toml::from_str(
            r#"[history]
enabled = true
health_degrading_ratio = 0.001
health_dropping_ratio = 0.02
alarm_drop_rate_per_sec = 50.0
alarm_drop_ratio = 0.05"#,
        )
        .unwrap();
        let h = cfg.history;
        assert_eq!(h.health_degrading_ratio, 0.001);
        assert_eq!(h.health_dropping_ratio, 0.02);
        assert_eq!(h.alarm_drop_rate_per_sec, 50.0);
        assert_eq!(h.alarm_drop_ratio, 0.05);

        // 缺省四键走 Default（serde default 保持现行为零漂移）
        let h = toml::from_str::<AppConfig>("[history]\nenabled = true\n")
            .unwrap()
            .history;
        assert_eq!(h.health_degrading_ratio, 0.005, "默认=T17 常量 0.5%");
        assert_eq!(h.health_dropping_ratio, 0.05, "默认=T17 常量 5%");
        assert_eq!(h.alarm_drop_rate_per_sec, 10.0, "默认=T18 常量 10/s");
        assert_eq!(h.alarm_drop_ratio, 0.01, "默认=T18 常量 1%");
    }

    /// Task B/#4：阈值边界校验——health 两键 (0,1] 且 degrading < dropping
    /// （档位有序）；alarm rate ≥ 0（0 合法=只按占比判）、ratio (0,1]。
    /// 0 无"禁用判档"语义（errors>0 降档独立于占比，恒 ok 会掩盖错误面）。
    #[test]
    fn history_config_validate_thresholds() {
        let base = HistoryConfig::default();
        assert_eq!(base.validate(), Ok(()), "默认阈值必须合法");

        // health_degrading_ratio：0 / >1 / ≥dropping（档位失序）拒绝
        let mut c = base.clone();
        c.health_degrading_ratio = 0.0;
        assert!(c.validate().is_err(), "degrading=0 必须拒绝");
        let mut c = base.clone();
        c.health_degrading_ratio = 1.5;
        assert!(c.validate().is_err(), "degrading>1 必须拒绝");
        // health_dropping_ratio：0 / >1 拒绝
        let mut c = base.clone();
        c.health_dropping_ratio = 0.0;
        assert!(c.validate().is_err(), "dropping=0 必须拒绝");
        let mut c = base.clone();
        c.health_dropping_ratio = 1.01;
        assert!(c.validate().is_err(), "dropping>1 必须拒绝");
        // 档位有序：degrading ≥ dropping 拒绝（相等也拒——三档退化为两档）
        let mut c = base.clone();
        c.health_degrading_ratio = 0.05;
        assert!(c.validate().is_err(), "degrading ≥ dropping 必须拒绝");

        // alarm_drop_rate_per_sec：<0 拒绝（0 合法）；alarm_drop_ratio：
        // 0 / >1 拒绝
        let mut c = base.clone();
        c.alarm_drop_rate_per_sec = -1.0;
        assert!(c.validate().is_err(), "rate<0 必须拒绝");
        let mut c = base.clone();
        c.alarm_drop_ratio = 0.0;
        assert!(c.validate().is_err(), "ratio=0 必须拒绝");
        let mut c = base.clone();
        c.alarm_drop_ratio = 1.5;
        assert!(c.validate().is_err(), "ratio>1 必须拒绝");

        // 上确界/下确界合法：dropping=1、ratio=1、rate=0
        let mut c = base.clone();
        c.health_dropping_ratio = 1.0;
        assert_eq!(c.validate(), Ok(()), "dropping 上确界 1 合法");
        let mut c = base.clone();
        c.alarm_drop_ratio = 1.0;
        assert_eq!(c.validate(), Ok(()), "ratio 上确界 1 合法");
        let mut c = base.clone();
        c.alarm_drop_rate_per_sec = 0.0;
        assert_eq!(c.validate(), Ok(()), "rate=0 合法（只按占比判）");
    }

    /// [history] 边界校验拒绝（H4）：≥4 类非法值逐一 Err——零值破坏语义
    /// （channel 无法构造/攒批永不 flush/保留期吞全量数据）、超上限值使
    /// MiB→字节换算逼近溢出域。当前无 validate 实现（编译红起）。
    #[test]
    fn history_config_validate_rejects_out_of_bounds() {
        let base = HistoryConfig::default();

        let mut c = base.clone();
        c.channel_capacity = 0;
        assert!(c.validate().is_err(), "channel_capacity=0 必须拒绝");

        let mut c = base.clone();
        c.batch_max_rows = 0;
        assert!(c.validate().is_err(), "batch_max_rows=0 必须拒绝");

        let mut c = base.clone();
        c.row_group_size = 0;
        assert!(c.validate().is_err(), "row_group_size=0 必须拒绝");

        let mut c = base.clone();
        c.row_group_size = 65_537;
        assert!(c.validate().is_err(), "row_group_size 超上限必须拒绝");

        let mut c = base.clone();
        c.memory_limit_mb = 1 << 40;
        assert!(c.validate().is_err(), "memory_limit_mb=1<<40 必须拒绝");

        let mut c = base.clone();
        c.retention_days = 0;
        assert!(c.validate().is_err(), "retention_days=0 必须拒绝");

        let mut c = base.clone();
        c.data_dir = String::new();
        assert!(c.validate().is_err(), "data_dir 空串必须拒绝");

        let mut c = base.clone();
        c.flush_threshold_percent = 4;
        assert!(c.validate().is_err(), "flush_threshold_percent=4 必须拒绝");
        let mut c = base.clone();
        c.flush_threshold_percent = 31;
        assert!(c.validate().is_err(), "flush_threshold_percent=31 必须拒绝");

        // T14 负路径：writer_threads=0（单写线程是下确界，0 无"auto"语义）
        // 与 >64（8MiB 栈/线程 ×64=512MiB 已是荒谬配置）必须拒绝
        let mut c = base.clone();
        c.writer_threads = 0;
        assert!(c.validate().is_err(), "writer_threads=0 必须拒绝");
        let mut c = base.clone();
        c.writer_threads = 65;
        assert!(c.validate().is_err(), "writer_threads=65 必须拒绝");

        let mut c = base.clone();
        c.group_sync_timeout_secs = Some(0);
        assert!(c.validate().is_err(), "group_sync_timeout_secs=0 必须拒绝");
        let mut c = base.clone();
        c.group_sync_timeout_secs = Some(9);
        assert!(
            c.validate().is_err(),
            "group_sync_timeout_secs 不得大于 query_timeout_secs"
        );

        let mut c = base.clone();
        c.compaction_count_trigger = 1;
        assert!(c.validate().is_err(), "compaction_count_trigger=1 必须拒绝");
        let mut c = base.clone();
        c.compaction_count_trigger = 33;
        assert!(
            c.validate().is_err(),
            "compaction_count_trigger=33 必须拒绝"
        );

        let mut c = base.clone();
        c.maintenance_interval_secs = 0;
        assert!(
            c.validate().is_err(),
            "maintenance_interval_secs=0 必须拒绝"
        );

        let mut c = base.clone();
        c.max_unflushed_age_secs = 3_601;
        assert!(
            c.validate().is_err(),
            "max_unflushed_age_secs>3600 必须拒绝"
        );

        let mut c = base.clone();
        c.shard_duration_secs = Some(59);
        assert!(c.validate().is_err(), "shard_duration_secs=59 必须拒绝");
        let mut c = base.clone();
        c.shard_duration_secs = Some(86_401);
        assert!(c.validate().is_err(), "shard_duration_secs=86401 必须拒绝");
        let mut c = base.clone();
        c.retention_days = 1;
        c.shard_duration_secs = Some(86_400 + 1);
        assert!(
            c.validate().is_err(),
            "显式 shard_duration_secs 不得大于 retention"
        );
    }

    /// [history] 边界校验接受（H4）：默认值、各字段上下确界与 0 哨兵语义
    /// 全部 Ok——wal_sync_ms/close_timeout_secs 不设限（0 有合法语义：
    /// PerAppend 严格档 / 立即放弃等待）。
    #[test]
    fn history_config_validate_accepts_default_and_bounds() {
        assert_eq!(HistoryConfig::default().validate(), Ok(()));

        // 各字段上下确界同时取到仍合法
        let c = HistoryConfig {
            memory_limit_mb: 1 << 20,
            wal_size_limit_mb: 1,
            retention_days: 36_500,
            channel_capacity: 1 << 24,
            batch_max_rows: 1 << 20,
            cardinality_limit: 1 << 24,
            flush_threshold_percent: 30,
            compaction_count_trigger: 32,
            maintenance_interval_secs: 3_600,
            max_unflushed_age_secs: 3_600,
            shard_duration_secs: Some(86_400),
            compaction_pass_budget_secs: 3_600,
            // T14 上确界：writer_threads=64（最大分片数）
            writer_threads: 64,
            ..HistoryConfig::default()
        };
        assert_eq!(c.validate(), Ok(()), "上下确界组合必须合法");

        // 0 哨兵语义合法：cardinality_limit=0 自动档；wal_sync_ms=0 =
        // PerAppend；close_timeout_secs=0 = 立即放弃（均不设限字段）；
        let c = HistoryConfig {
            cardinality_limit: 0,
            wal_sync_ms: 0,
            close_timeout_secs: 0,
            ..HistoryConfig::default()
        };
        assert_eq!(c.validate(), Ok(()));
    }

    /// [rtdata] 默认值（P8 裁定）：订阅读源缺省 ksub——默认开，否则功能成暗线；
    /// 回退 poll 仅需显式配置一个键。
    #[test]
    fn rtdata_config_default_ksub() {
        let r = RtdataConfig::default();
        assert_eq!(r.sub_impl, SubImpl::Ksub, "P8：缺省 ksub");
        assert_eq!(
            AppConfig::default().rtdata.sub_impl,
            SubImpl::Ksub,
            "AppConfig 缺省同样 ksub"
        );
    }

    /// [rtdata] toml 解析：显式 poll/ksub 覆盖；缺节走 Default（ksub）。
    #[test]
    fn rtdata_config_toml_parse() {
        let cfg: AppConfig = toml::from_str("[rtdata]\nsub_impl = \"poll\"\n").unwrap();
        assert_eq!(cfg.rtdata.sub_impl, SubImpl::Poll, "显式 poll 回退开关");
        let cfg: AppConfig = toml::from_str("[rtdata]\nsub_impl = \"ksub\"\n").unwrap();
        assert_eq!(cfg.rtdata.sub_impl, SubImpl::Ksub);
        let cfg: AppConfig = toml::from_str("[pipeline]\nworkers = 2\n").unwrap();
        assert_eq!(
            cfg.rtdata.sub_impl,
            SubImpl::Ksub,
            "无 [rtdata] 节走 Default（ksub）"
        );
    }

    /// P1-1：rtdata 内存预算缺省 512 MiB，显式配置可覆盖。
    #[test]
    fn rtdata_max_memory_default_and_override() {
        let cfg: AppConfig = toml::from_str("").unwrap();
        assert_eq!(cfg.rtdata.max_memory_mb, DEFAULT_RTDATA_MAX_MEMORY_MB);
        let cfg: AppConfig = toml::from_str("[rtdata]\nmax_memory_mb = 64\n").unwrap();
        assert_eq!(cfg.rtdata.max_memory_mb, 64);
    }

    fn load_toml(tag: &str, body: &str) -> Result<AppConfig, RsIotError> {
        let path =
            std::env::temp_dir().join(format!("rsiot-cfg-{tag}-{}.toml", std::process::id()));
        std::fs::write(&path, body).expect("write temp config");
        let res = AppConfig::load_or_default(Some(&path));
        let _ = std::fs::remove_file(&path);
        res
    }

    /// P1-1：0 会关闭 lux eviction（重新变成无上限），加载期必须拒绝。
    #[test]
    fn load_or_default_rejects_zero_rtdata_memory_budget() {
        let res = load_toml("rtdata-zero", "[rtdata]\nmax_memory_mb = 0\n");
        assert!(res.is_err(), "max_memory_mb=0 必须被拒绝，实际: {res:?}");
    }

    /// P1-1：超大内存预算同样拒绝，防止 MiB→字节换算溢出/失控。
    #[test]
    fn load_or_default_rejects_excessive_rtdata_memory_budget() {
        let res = load_toml(
            "rtdata-huge",
            &format!("[rtdata]\nmax_memory_mb = {}\n", (1usize << 20) + 1),
        );
        assert!(
            res.is_err(),
            "超上限 max_memory_mb 必须被拒绝，实际: {res:?}"
        );
    }

    #[test]
    fn rtdata_memory_budget_accepts_boundaries() {
        let mut cfg = RtdataConfig {
            max_memory_mb: 1,
            ..Default::default()
        };
        assert_eq!(cfg.validate(), Ok(()), "1 MiB 下界合法");
        cfg.max_memory_mb = 1 << 20;
        assert_eq!(cfg.validate(), Ok(()), "1 TiB 上界合法");
    }

    /// [meta] 加载期钳制（P0 §5.1；复审 L13 补测）：ttl 0 → 默认 30 天，
    /// cap 钳 1..=500。0/超大值静默回合法域（治理面不阻断启动），但绝不能让
    /// cap=0 进入路由——`truncate(0)` 加阈值 0 会让每次写都紧缩并清空历史。
    #[test]
    fn meta_config_sanitize_clamps_zero_and_overflow() {
        let mut m = MetaConfig {
            versions_ttl_secs: 0,
            versions_cap: 0,
        };
        m.sanitize();
        assert_eq!(m.versions_ttl_secs, 2_592_000, "ttl=0 应回落 30 天");
        assert_eq!(m.versions_cap, 1, "cap=0 应钳到 1（否则历史必被清空）");

        let mut m = MetaConfig {
            versions_ttl_secs: 7,
            versions_cap: 10_000,
        };
        m.sanitize();
        assert_eq!(m.versions_ttl_secs, 7, "非零 ttl 原样保留");
        assert_eq!(m.versions_cap, 500, "cap 上限 500");

        // 缺 [meta] 节 → Default 已合法（sanitize 幂等）
        let cfg: AppConfig = toml::from_str("").unwrap();
        assert_eq!(cfg.meta.versions_ttl_secs, 2_592_000);
        assert_eq!(cfg.meta.versions_cap, 50);
    }
}
