//! 插件 trait 契约。Lite_IOT 的 `Plugin.Execute(appConfig, devices, dataQueue,
//! syncDataQueue, wg, stopChan)` 在此按职责拆为正交的 `Source` / `Sink` /
//! `Processor`，用 Rust async + `CancellationToken` 表达生命周期。

use crate::host::HostContext;
use crate::plugin::sample_sender::SampleSender;
use crate::types::{CtlMessage, InstConfig, Sample};
use async_trait::async_trait;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// 南向：产出数据。`datasim` 等模拟/采集插件实现此 trait。
///
/// `run` 在独立 tokio task 中执行，通过 `tx` 推送 `Sample`，从 `cmd_rx`
/// 接收下行命令，`token` 触发退出。
#[async_trait]
pub trait Source: Send + Sync {
    /// 插件名（注册表 key，对应 `InstConfig::app_code`）。
    fn name(&self) -> &'static str;

    /// 运行采集循环：产出经 `tx` 推入 hub，命令从 `cmd_rx` 消费，`token` 取消时退出。
    ///
    /// `tx` 是 [`SampleSender`]（D-OWN-1：`send`/`try_send` 遮蔽转发前把 devid
    /// 归属登记到 lux dev2inst）；`Deref` 回 `mpsc::Sender` 兼容其余用法。
    async fn run(
        &self,
        ctx: HostContext,
        inst: InstConfig,
        tx: SampleSender,
        cmd_rx: mpsc::Receiver<CtlMessage>,
        token: CancellationToken,
    );
}

/// 北向：**数据出口插件**（指南 §5，2026-12-28 语义宽化）。两种角色：
///
/// - **D1 推送型**（现役唯一实现 `luaNorth`）：本地主动把数据发往外部（MQTT PUBLISH 等）。
/// - **D2 服务端/从站型**（规划中：Modbus slave / IEC-104 从站等）：监听端口接受外部主站
///   接入，按请求从 rtdata 现算应答（pull + 现算，不引入第二缓存）。
///
/// `rx` 是为**未来 push 型逐 tag 低延迟发布**保留的通道，pipeline 当前不向 Sink
/// fan-out（`start_sink` 的发送端不写入，rx 收不到样本）——**D1/D2 均忽略 `rx`、
/// 自行从 lux rtdata pull**，这是契约的一部分而非疏漏。D2 的服务端生命周期
/// （accept 循环、多主站连接、优雅停机）在 `run` 的 `token.cancelled()` 分支内自管，
/// 与 Source 同构。主站写值经 `ctx.ctl_registry` 下行（见指南 §5.6）。
#[async_trait]
pub trait Sink: Send + Sync {
    /// 插件名（注册表 key）。
    fn name(&self) -> &'static str;

    /// 运行出口循环：D1 消费 `rx`（当前无产出，实际走 pull）或周期发布；D2 在
    /// 本函数内 accept 外部主站。命令从 `cmd_rx` 消费，`token` 取消时退出。
    async fn run(
        &self,
        ctx: HostContext,
        inst: InstConfig,
        rx: mpsc::Receiver<Sample>,
        cmd_rx: mpsc::Receiver<CtlMessage>,
        token: CancellationToken,
    );
}

/// L2 数据转换。默认 `PassthroughProcessor`；`feature=transform` 时可用 `RhaiProcessor`。
#[async_trait]
pub trait Processor: Send + Sync {
    /// 返回 None 表示丢弃该样本。
    async fn process(&self, sample: Sample) -> Option<Sample>;
}
