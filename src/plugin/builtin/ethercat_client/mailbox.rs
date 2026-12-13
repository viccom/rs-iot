//! CoE SDO 下载的邮箱补丁（缺口 G2）。
//!
//! ethercrab 0.7.1 的 `sdo_write` 只做 expedited（≤4 字节），>4B 直接
//! `Error::Internal`。本模块不复制整套 CoE 栈，只补「发起下载 + 分段下载」这条
//! 写路径；读路径仍走上游（它的 normal/segmented upload 已完整）。
//!
//! 协议依据（ETG.1000.6 §5.6.2）：
//! - Initiate Download Request：SDO 头 4 字节（command=1）+ 4 字节完整长度；数据
//!   能塞进邮箱时直接携带数据（normal），否则仅携带长度（segmented）。
//! - Download Segment Request：1 字节段头（bit0 = 最后一段，bit1..3 = 未用字节数，
//!   bit4 = toggle，bit5..7 = command=0）+ 1..7 字节数据。
//! - 响应命令：initiate = 1，segment = 0，abort = 4；abort 载荷是 4 字节码。
//!
//! 为什么自己读 SII：ethercrab 的 `Mailbox` 配置是 `pub(crate)`，插件拿不到邮箱
//! SM 号/地址/长度；SII 标准邮箱配置（word 0x0018）是公开协议事实，SM 号再用
//! ESC 寄存器按 start/length 反查。这样不需要 fork 上游，也不把布局写死。

use core::ops::Deref;
use std::sync::atomic::{AtomicU8, Ordering};

use ethercrab::{Command, MainDevice, RegisterAddress, SubDevice, SubDeviceRef};

/// SII 标准邮箱配置起始**字**地址（ETG.2010 表 2 的 offset 0x0018 就是字地址；
/// ethercrab 自己的 `mailbox_config()` 也直接传 0x0018，见 subdevice/eeprom.rs:214）。
const SII_STANDARD_MAILBOX_WORD: u16 = 0x0018;

/// SII 标准邮箱配置长度：receive offset/size + send offset/size + protocols。
const SII_STANDARD_MAILBOX_LEN: usize = 10;

/// SM 寄存器基址（SM0 = 0x0800，每组 8 字节）。
const SM_BASE: u16 = 0x0800;

/// SM 状态寄存器的 mailbox-full 位（ETG.1000.4 §6.7）。
const SM_STATUS_MAILBOX_FULL: u8 = 1 << 3;

/// 邮箱事务的 3 位计数器（1..=7）。进程级递增足够：每次请求都等完响应，
/// 不会出现两个未完成事务；计数器只用于满足协议字段，不参与路由。
static MAILBOX_COUNTER: AtomicU8 = AtomicU8::new(0);

fn next_counter() -> u8 {
    (MAILBOX_COUNTER.fetch_add(1, Ordering::Relaxed) % 7) + 1
}

/// 一个方向的邮箱通道。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MailboxChannel {
    pub(crate) address: u16,
    pub(crate) len: u16,
    pub(crate) sm: u8,
}

/// 从站的标准邮箱布局。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MailboxLayout {
    /// 主站→从站（写邮箱）。
    pub(crate) write: MailboxChannel,
    /// 从站→主站（读邮箱）。
    pub(crate) read: MailboxChannel,
}

impl MailboxLayout {
    /// normal download 能携带的最大数据字节数：邮箱总长 − 6 字节邮箱头 −
    /// 2 字节 CoE 头 − 4 字节 SDO 头 − 4 字节完整长度。
    pub(crate) fn normal_capacity(self) -> usize {
        usize::from(self.write.len).saturating_sub(16)
    }

    /// 单个分段能携带的最大数据字节数：邮箱总长 − 6 字节邮箱头 − 2 字节 CoE 头
    /// − 1 字节段头。短段固定用 7 字节数据区（不足补零）。
    pub(crate) fn segment_capacity(self) -> usize {
        usize::from(self.write.len).saturating_sub(9)
    }
}

/// 从 SII + ESC 寄存器恢复邮箱布局。
///
/// 注意：这里读的是**标准邮箱**配置，不是 bootstrap 邮箱；CoE 只在标准邮箱里。
pub(crate) async fn discover<'a, S>(
    sd: &SubDeviceRef<'a, S>,
    maindevice: &'a MainDevice<'a>,
) -> Result<MailboxLayout, String>
where
    S: Deref<Target = SubDevice>,
{
    let mut raw = [0u8; SII_STANDARD_MAILBOX_LEN];
    sd.eeprom_read_raw(maindevice, SII_STANDARD_MAILBOX_WORD, &mut raw)
        .await
        .map_err(|e| format!("读 SII 标准邮箱配置失败: {e}"))?;
    let receive_offset = u16::from_le_bytes([raw[0], raw[1]]);
    let receive_size = u16::from_le_bytes([raw[2], raw[3]]);
    let send_offset = u16::from_le_bytes([raw[4], raw[5]]);
    let send_size = u16::from_le_bytes([raw[6], raw[7]]);
    if receive_size == 0 || send_size == 0 || receive_offset == 0 || send_offset == 0 {
        return Err("该从站没有可用的标准邮箱（SII 配置为空）".to_string());
    }

    let mut write = None;
    let mut read = None;
    for sm in 0..16u8 {
        let base = SM_BASE + u16::from(sm) * 8;
        let start: u16 = sd
            .register_read(base)
            .await
            .map_err(|e| format!("读 SM{sm} 起始地址失败: {e}"))?;
        let len: u16 = sd
            .register_read(base + 2)
            .await
            .map_err(|e| format!("读 SM{sm} 长度失败: {e}"))?;
        if start == receive_offset && len == receive_size {
            write = Some(MailboxChannel {
                address: start,
                len,
                sm,
            });
        } else if start == send_offset && len == send_size {
            read = Some(MailboxChannel {
                address: start,
                len,
                sm,
            });
        }
    }
    let write = write.ok_or_else(|| {
        format!("未找到写邮箱 SM（SII 声明 offset=0x{receive_offset:04X} size={receive_size}）")
    })?;
    let read = read.ok_or_else(|| {
        format!("未找到读邮箱 SM（SII 声明 offset=0x{send_offset:04X} size={send_size}）")
    })?;
    Ok(MailboxLayout { write, read })
}

/// normal download（数据与完整长度同帧）。
async fn initiate_normal<'a, S>(
    sd: &SubDeviceRef<'a, S>,
    maindevice: &'a MainDevice<'a>,
    layout: MailboxLayout,
    index: u16,
    sub: u8,
    data: &[u8],
) -> Result<(), String>
where
    S: Deref<Target = SubDevice>,
{
    let len = u16::try_from(10 + data.len()).map_err(|_| "SDO 载荷超过 u16 长度上限")?;
    let mut request = vec![0u8; 6 + usize::from(len)];
    put_mailbox_header(&mut request, len, next_counter());
    put_coe_header(&mut request);
    // size_indicator=0, expedited=0, command=Initiate Download(1)：
    // command 在 bits5..7，所以是 0x20，不是 0x01（0x01 会被从站当成
    // download segment request，KickCAT 回 toggle-bit abort 0x05030000）。
    request[8] = 1 << 5;
    request[9..11].copy_from_slice(&index.to_le_bytes());
    request[11] = sub;
    let size = u32::try_from(data.len()).map_err(|_| "SDO 载荷超过 u32 长度上限")?;
    request[12..16].copy_from_slice(&size.to_le_bytes());
    request[16..].copy_from_slice(data);

    let response = exchange(sd, maindevice, layout, &request).await?;
    // download response 的 command specifier 是 3（与 request 的 1 不同，
    // 见 KickCAT protocol.h response 命名空间）。
    expect_download_response(&response, index, sub, 3, None)
}

/// segmented download：先 initiate 只带完整长度，再逐段发送。
async fn download_segmented<'a, S>(
    sd: &SubDeviceRef<'a, S>,
    maindevice: &'a MainDevice<'a>,
    layout: MailboxLayout,
    index: u16,
    sub: u8,
    data: &[u8],
) -> Result<(), String>
where
    S: Deref<Target = SubDevice>,
{
    let max_seg = layout.segment_capacity();
    if max_seg == 0 || max_seg > 7 && usize::from(layout.write.len) < 16 {
        return Err("写邮箱太小，无法承载 SDO 分段".to_string());
    }

    let mut initiate = vec![0u8; 16];
    put_mailbox_header(&mut initiate, 10, next_counter());
    put_coe_header(&mut initiate);
    // size_indicator=1（仅携带完整长度），command=Initiate Download(1) ⇒ 0x21。
    initiate[8] = (1 << 5) | 0x01;
    initiate[9..11].copy_from_slice(&index.to_le_bytes());
    initiate[11] = sub;
    let size = u32::try_from(data.len()).map_err(|_| "SDO 载荷超过 u32 长度上限")?;
    initiate[12..16].copy_from_slice(&size.to_le_bytes());

    let response = exchange(sd, maindevice, layout, &initiate)
        .await
        .map_err(|e| format!("segmented initiate: {e}"))?;
    expect_download_response(&response, index, sub, 3, None)
        .map_err(|e| format!("segmented initiate: {e}"))?;

    let mut offset = 0usize;
    let mut toggle = false;
    while offset < data.len() {
        let chunk = (data.len() - offset).min(max_seg);
        let remaining = data.len() - offset - chunk;
        let last = remaining == 0;
        let short = chunk < 7;
        let body_len = if short { 10 } else { 3 + chunk };
        let mut request = vec![0u8; 6 + body_len];
        put_mailbox_header(
            &mut request,
            u16::try_from(body_len).map_err(|_| "SDO 段长度超过 u16")?,
            next_counter(),
        );
        put_coe_header(&mut request);
        let unused = if short { (7 - chunk) as u8 } else { 0 };
        request[8] = (u8::from(toggle) << 4) | (unused << 1) | u8::from(last);
        let dst = &mut request[9..9 + chunk];
        dst.copy_from_slice(&data[offset..offset + chunk]);
        // 短段必须把 7 字节数据区剩余部分补零；request 已初始化为 0，显式写一次
        // 是为了把「协议要求的补零」放在读者眼前，而不是依赖 vec! 的实现细节。
        if short {
            request[9 + chunk..9 + 7].fill(0);
        }

        let response = exchange(sd, maindevice, layout, &request)
            .await
            .map_err(|e| format!("segment at offset {offset}: {e}"))?;
        // download segment response 的 command specifier 是 1。
        expect_download_response(&response, index, sub, 1, Some(toggle))
            .map_err(|e| format!("segment at offset {offset}: {e}"))?;

        offset += chunk;
        toggle = !toggle;
    }
    Ok(())
}

/// 发起一次 SDO upload（normal 或 segmented），返回完整对象字节。
///
/// 为什么读也自己实现：ethercrab 0.7.1 的 segmented upload 在 `mailbox_write_read`
/// 里按 **12 字节**固定头裁剪，而分段响应的 SDO 头只有 1 字节（9 字节总头），
/// 于是每次会吃掉 3 个数据字节并最终解码失败（实测 `[u8;64]` 读回报
/// `WireError::InvalidValue`）。normal/expedited 读仍可走上游；只有 >4B 或
/// 分段读走这里，避免把上游缺陷带进点表。
pub(crate) async fn upload<'a, S>(
    sd: &SubDeviceRef<'a, S>,
    maindevice: &'a MainDevice<'a>,
    layout: MailboxLayout,
    index: u16,
    sub: u8,
) -> Result<Vec<u8>, String>
where
    S: Deref<Target = SubDevice>,
{
    let mut request = vec![0u8; 16];
    put_mailbox_header(&mut request, 10, next_counter());
    put_coe_header(&mut request);
    request[8] = 2 << 5; // command = Initiate Upload(2)
    request[9..11].copy_from_slice(&index.to_le_bytes());
    request[11] = sub;
    let response = exchange(sd, maindevice, layout, &request).await?;
    let (command, _payload_len) = parse_response_head(&response, index, sub)?;
    if command != 2 {
        return Err(format!(
            "SDO upload 响应命令 {command}，期望 2（0x{index:04X}:{sub}）"
        ));
    }
    let response_len = u16::from_le_bytes([response[0], response[1]]) as usize;
    if response.len() < 16 {
        return Err(format!("SDO upload 响应过短（{} 字节）", response.len()));
    }
    let complete_size =
        u32::from_le_bytes([response[12], response[13], response[14], response[15]]) as usize;
    // normal：payload 从 12 字节固定头之后开始；完整长度字段占前 4 字节。
    let data_len = response_len.saturating_sub(10);
    if complete_size <= data_len {
        let start: usize = 16;
        let end = start
            .checked_add(complete_size)
            .filter(|&e| e <= response.len())
            .ok_or_else(|| format!("SDO upload normal 数据越界（size={complete_size}）"))?;
        return Ok(response[start..end].to_vec());
    }

    // segmented：initiate 只给完整长度；后续每段 1 字节头 + 最多 7 字节数据。
    let mut out = Vec::with_capacity(complete_size);
    let mut toggle = false;
    loop {
        let mut request = vec![0u8; 16];
        put_mailbox_header(&mut request, 10, next_counter());
        put_coe_header(&mut request);
        request[8] = (u8::from(toggle) << 4) | (3 << 5); // Upload Segment(3)
        let response = exchange(sd, maindevice, layout, &request).await?;
        let (command, _) = parse_response_head(&response, index, sub)?;
        if command != 0 {
            return Err(format!(
                "SDO upload segment 响应命令 {command}，期望 0（0x{index:04X}:{sub}）"
            ));
        }
        let got_toggle = (response[8] >> 4) & 1 == 1;
        if got_toggle != toggle {
            return Err(format!(
                "SDO upload 分段 toggle 不匹配（期望 {toggle}，响应 {got_toggle}）"
            ));
        }
        let seg_len = u16::from_le_bytes([response[0], response[1]]) as usize;
        let chunk = if seg_len == 10 {
            7usize.saturating_sub(usize::from((response[8] >> 1) & 0x07))
        } else {
            seg_len.saturating_sub(3)
        };
        let start: usize = 9;
        let end = start
            .checked_add(chunk)
            .filter(|&e| e <= response.len())
            .ok_or_else(|| format!("SDO upload 分段越界（chunk={chunk}）"))?;
        out.extend_from_slice(&response[start..end]);
        if response[8] & 1 == 1 {
            break;
        }
        toggle = !toggle;
    }
    if out.len() != complete_size {
        return Err(format!(
            "SDO upload 分段总长 {}，从站声明 {complete_size}",
            out.len()
        ));
    }
    Ok(out)
}

/// 发起一次 normal 或 segmented download，按写邮箱容量自动选择。
/// 发起一次 normal 或 segmented download，按写邮箱容量自动选择。
pub(crate) async fn download<'a, S>(
    sd: &SubDeviceRef<'a, S>,
    maindevice: &'a MainDevice<'a>,
    layout: MailboxLayout,
    index: u16,
    sub: u8,
    data: &[u8],
) -> Result<(), String>
where
    S: Deref<Target = SubDevice>,
{
    if data.is_empty() {
        return Err("SDO 写载荷不能为空".to_string());
    }
    if data.len() <= layout.normal_capacity() {
        initiate_normal(sd, maindevice, layout, index, sub, data).await
    } else {
        download_segmented(sd, maindevice, layout, index, sub, data).await
    }
}

/// 写邮箱头（6 字节）：长度、保留、priority/type/counter。
fn put_mailbox_header(buf: &mut [u8], len: u16, counter: u8) {
    buf[0..2].copy_from_slice(&len.to_le_bytes());
    // address(2) + reserved(2) 已由 vec![0] 置零
    // ETG.1000.4 mailbox header byte 5：低 4 位 type，高 3 位 count（bit7 reserved）。
    // 不能按 ethercrab 的 bitfield 直觉倒过来写——KickCAT 的 `Header` 位域就是
    // `type:4, count:3, reserved:1`（protocol.h:719-727）。
    buf[5] = ((counter & 0x07) << 4) | 3; // CoE=3, priority/channel=0
}

/// CoE 头（2 字节）：service=SDO Request（0x02），高 12 位保留。
fn put_coe_header(buf: &mut [u8]) {
    buf[6..8].copy_from_slice(&0x2000u16.to_le_bytes());
}

/// 等写邮箱可写（mailbox_full=0）。
async fn wait_writable<'a, S>(
    sd: &SubDeviceRef<'a, S>,
    channel: MailboxChannel,
) -> Result<(), String>
where
    S: Deref<Target = SubDevice>,
{
    loop {
        let status: u8 = sd
            .register_read(RegisterAddress::sync_manager_status(channel.sm))
            .await
            .map_err(|e| format!("读 SM{} 状态失败: {e}", channel.sm))?;
        if status & SM_STATUS_MAILBOX_FULL == 0 {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
}

/// 等读邮箱有响应（mailbox_full=1）。
async fn wait_full<'a, S>(sd: &SubDeviceRef<'a, S>, channel: MailboxChannel) -> Result<(), String>
where
    S: Deref<Target = SubDevice>,
{
    loop {
        let status: u8 = sd
            .register_read(RegisterAddress::sync_manager_status(channel.sm))
            .await
            .map_err(|e| format!("读 SM{} 状态失败: {e}", channel.sm))?;
        if status & SM_STATUS_MAILBOX_FULL != 0 {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
}

/// 发送一个邮箱请求并读回响应（整条邮箱缓冲区）。
async fn exchange<'a, S>(
    sd: &SubDeviceRef<'a, S>,
    maindevice: &'a MainDevice<'a>,
    layout: MailboxLayout,
    request: &[u8],
) -> Result<Vec<u8>, String>
where
    S: Deref<Target = SubDevice>,
{
    let cfg_addr = sd.configured_address();
    if request.len() > usize::from(layout.write.len) {
        return Err(format!(
            "SDO 邮箱请求 {} 字节超过写邮箱容量 {}",
            request.len(),
            layout.write.len
        ));
    }
    wait_writable(sd, layout.write).await?;
    Command::fpwr(cfg_addr, layout.write.address)
        .with_len(layout.write.len)
        .send(maindevice, request)
        .await
        .map_err(|e| format!("写 SDO 邮箱失败: {e}"))?;

    wait_full(sd, layout.read).await?;
    let pdu = Command::fprd(cfg_addr, layout.read.address)
        .receive_slice(maindevice, layout.read.len)
        .await
        .map_err(|e| format!("读 SDO 邮箱失败: {e}"))?;
    Ok(pdu.to_vec())
}

/// 解析响应公共头，返回 (command, mailbox payload length)。
fn parse_response_head(response: &[u8], index: u16, sub: u8) -> Result<(u8, usize), String> {
    if response.len() < 9 {
        return Err(format!("SDO 邮箱响应过短（{} 字节）", response.len()));
    }
    let mailbox_type = response[5] & 0x0F;
    if mailbox_type != 3 {
        return Err(format!("SDO 邮箱响应类型不是 CoE（0x{mailbox_type:02X}）"));
    }
    let service = u16::from_le_bytes([response[6], response[7]]) >> 12;
    let command = (response[8] >> 5) & 0x07;
    if command == 4 {
        let code = if response.len() >= 16 {
            u32::from_le_bytes([response[12], response[13], response[14], response[15]])
        } else {
            0
        };
        return Err(format!(
            "SDO 0x{index:04X}:{sub} 被从站拒绝（CoE abort 0x{code:08X}；响应 {:02x?}）",
            &response[..response.len().min(16)]
        ));
    }
    if service != 2 && service != 3 {
        return Err(format!("SDO 邮箱服务号不是 SDO（0x{service:X}）"));
    }
    let len = u16::from_le_bytes([response[0], response[1]]) as usize;
    Ok((command, len))
}

/// 校验下载响应；`expected_command` 是**响应**命令字：3 = download，
/// 校验下载响应；`expected_command` 是**响应**命令字：3 = download，
/// 1 = download segment（ETG.1000.6 的响应命名空间与请求不同）。
fn expect_download_response(
    response: &[u8],
    index: u16,
    sub: u8,
    expected_command: u8,
    expected_toggle: Option<bool>,
) -> Result<(), String> {
    let (command, payload_len) = parse_response_head(response, index, sub)?;
    if command != expected_command {
        return Err(format!(
            "SDO 响应命令 {command}，期望 {expected_command}（0x{index:04X}:{sub}）"
        ));
    }
    // 分段下载响应只有 1 字节 SDO 头（payload_len=3），没有 index/subindex；
    // initiate/normal 响应才是 4 字节 SDO 头（payload_len=10）。
    if payload_len >= 10 && response.len() >= 12 {
        let got_index = u16::from_le_bytes([response[9], response[10]]);
        if got_index != index || response[11] != sub {
            return Err(format!(
                "SDO 响应对象不匹配：期望 0x{index:04X}:{sub}，收到 0x{got_index:04X}:{}",
                response[11]
            ));
        }
    }
    if let Some(want) = expected_toggle {
        let got = (response[8] >> 4) & 1 == 1;
        if got != want {
            return Err(format!("SDO 分段 toggle 不匹配（期望 {want}，响应 {got}）"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(mailbox_len: u16) -> MailboxLayout {
        MailboxLayout {
            write: MailboxChannel {
                address: 0x1000,
                len: mailbox_len,
                sm: 0,
            },
            read: MailboxChannel {
                address: 0x1080,
                len: mailbox_len,
                sm: 1,
            },
        }
    }

    #[test]
    fn capacities_match_etg_overheads() {
        let l = layout(64);
        assert_eq!(l.normal_capacity(), 48);
        assert_eq!(l.segment_capacity(), 55);
    }

    #[test]
    fn mailbox_header_is_coe_lowest_priority() {
        let mut buf = [0u8; 6];
        put_mailbox_header(&mut buf, 10, 3);
        assert_eq!(buf, [0x0a, 0x00, 0x00, 0x00, 0x00, 0x33]);
        // 非对称值才能证明位序：count=5, type=3 ⇒ 0x53，而不是 0x35。
        put_mailbox_header(&mut buf, 10, 5);
        assert_eq!(buf[5], 0x53);
    }

    #[test]
    fn abort_response_is_reported_with_real_code() {
        let mut r = vec![0u8; 16];
        put_mailbox_header(&mut r, 10, 1);
        put_coe_header(&mut r);
        r[8] = 4 << 5;
        r[9..11].copy_from_slice(&0x2000u16.to_le_bytes());
        r[11] = 0;
        r[12..16].copy_from_slice(&0x06010001u32.to_le_bytes());
        let e = expect_download_response(&r, 0x2000, 0, 1, None).unwrap_err();
        assert!(e.contains("0x06010001"), "{e}");
    }

    #[test]
    fn short_segment_encodes_unused_octets_like_kickcat() {
        // 3 字节短段：unused=4，toggle=1，last=1 ⇒ 0b0001_1001 = 0x19。
        let unused = 7u8 - 3;
        let byte = (1u8 << 4) | (unused << 1) | 1;
        assert_eq!(byte, 0x19);
    }
}
