//! 位级映射表 (G1 + G3): 把从站 PDO 映射条目换算成 "对象 -> 字节/位"。
//!
//! 为什么必须自己算: ethercrab 的 PDI 只有字节粒度 (`src/pdi.rs:9` 位打包分支被
//! 注释禁用), 而 bool 点位按位打包; 它也不解析 ESI/XML (设计 5-G3), 所以
//! "哪个对象落在哪个字节/位" 只能由本模块在配置期从 SDO 读回的映射条目推导。
//!
//! 打包规则: 连续位压缩, 位序 LSB-first (设计 4.2)。依据是上游自身的算法
//! (`src/subdevice/configuration.rs`): 365 行 `pdo_bit_len += mapping_bit_len`,
//! 380 行 `sm_bit_len += pdo_bit_len` (跨 PDO 继续累加, 中间不进位), 414 行
//! `write_sm_config(.., (sm_bit_len + 7) / 8)` (只在 SM 末尾折算字节数)。
//!
//! 也就是说 12 个 1 位条目再接 1 个 16 位条目时, 总长是 12+16=28 bit → 4 字节,
//! 那个 16 位对象从第 12 位 (byte 1 bit 4) 开始, 而**不是**「跳到下一个 2 字节边界」。
//! 需要对齐时由从站在映射表里显式声明 padding 条目 (`0x0000:00`) 来表达; 主站擅自
//! 补零会让整段数据错位 —— 那是静默的错值, 比报错危险。
//!
//! 由此推出首版限制: 连续压缩会让多字节对象落在非字节边界 (上面那个例子就是),
//! 而点表的 `.bit` 只对 bool 合法 (设计 4.3 闸 3)、pdi 层也只支持从字节边界开始的
//! 多字节值。这类布局在本插件里**显式拒绝**并点名条目序号, 不做「看起来能读其实
//! 错位」的静默妥协。真实设备的映射表按 ETG 规则自带 padding, 因此极少触发。
//!
//! 首版只接受 1..=7 位位段与 8/16/32 位对象; 0 位或 >32 位一律整体拒绝,
//! 绝不静默截断 (对齐设计 5-G4 的 "不做静默截断" 红线)。

use super::address::Kind;

/// 一条 PDO 映射条目 (从 0x16xx / 0x1Axx 对象读回的三元组)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PdoEntry {
    /// 对象索引 (padding 为 0x0000)。
    pub(crate) index: u16,
    /// 子索引。
    pub(crate) sub: u8,
    /// 位宽。
    pub(crate) bit_len: u16,
}

impl PdoEntry {
    /// padding 条目 (ETG 约定 index=0 且 sub=0)。
    #[must_use]
    pub(crate) fn is_padding(self) -> bool {
        self.index == 0 && self.sub == 0
    }
}

/// 一个可寻址对象在 PDI 分段内的位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Slot {
    /// 对象索引。
    pub(crate) index: u16,
    /// 子索引。
    pub(crate) sub: u8,
    /// 起始字节（分段内偏移）。
    pub(crate) byte: usize,
    /// 位号 0..=7；`None` = 整字节对象。
    pub(crate) bit: Option<u8>,
    /// 位宽。
    pub(crate) bit_len: u16,
}

/// 一个点表偏移在映射表里的落点归类（设计 §5-G3 的诊断面）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Placement {
    /// 完整落在某个可寻址对象内。
    InObject {
        /// 对象索引。
        index: u16,
        /// 子索引。
        sub: u8,
        /// 该对象在分段内的起始字节。
        byte: usize,
        /// 该对象的起始位号（`None` = 整字节对象）。
        bit: Option<u8>,
        /// 对象位宽。
        bit_len: u16,
    },
    /// 落在 padding 间隙（index=0 的条目）里——读到的不是任何对象的数据。
    Padding,
    /// 跨了对象边界。
    Straddle,
    /// 不在映射表覆盖的位范围内。
    Outside,
}

/// 一个点位在映射表里应占的**位宽**（与 `pdi::read_pdu` 的取数口径严格一致）。
///
/// 为什么收成函数而不留在调用点内联：诊断（[`Mapping::place`]）与取数
/// （`pdi::read_pdu`）必须对「这个点占几位」给出同一个答案，否则会出现「值投对了、
/// 日志却在报警」这种互相矛盾的现场证据——e2e 的 G3 日志就抓到过一次（bool 位点被
/// 按 8 位算，于是正确的 `2.0`/`2.7` 被误报成跨对象/越界）。
#[must_use]
pub(crate) fn point_bit_width(bit: Option<u8>, kind: Kind) -> u16 {
    // 带位号即单位布尔（§4.3 闸 3 保证 `.bit` 只对 bool 合法）；其余按整字节宽。
    if bit.is_some() {
        1
    } else {
        u16::try_from(kind.width() * 8).unwrap_or(u16::MAX)
    }
}

/// 槽位的起始位坐标（`byte*8 + bit`）；溢出返回 `None`（异常偏移不得让诊断 panic）。
fn slot_start(slot: &Slot) -> Option<usize> {
    slot.byte
        .checked_mul(8)
        .map(|b| b + usize::from(slot.bit.unwrap_or(0)))
}

/// 位宽 -> 点位类型（`Kind::width() * 8` 的逆变换）。
///
/// 注意 i/u 无法从位宽区分——PDO 条目只给位宽，符号性来自 ESI/字典。
/// 因此这里只用于**校验**「点表声明的类型与对象宽度是否一致」，
/// 而实际解读字节用的 `Kind` 始终来自点表（用户声明）。
#[cfg(test)]
#[must_use]
pub(crate) fn kind_for_width(bit_len: u16) -> Option<Kind> {
    match bit_len {
        1..=7 => Some(Kind::Bool),
        8 => Some(Kind::U8),
        16 => Some(Kind::U16),
        32 => Some(Kind::U32),
        _ => None,
    }
}

/// 点表类型与对象位宽是否相容（同宽即可，符号差异不算冲突）。
#[must_use]
pub(crate) fn kind_matches_width(kind: Kind, bit_len: u16) -> bool {
    match kind {
        // bool 有两种合法映射：整字节（8 位）与位级（1 位）——§4.3 闸 3 规定 `.bit`
        // 只对 bool 开放，反过来 bool 也只可能对应这两种位宽。早先这里只认 8 位，
        // 于是每个**正确**的位级 bool 点都被判成类型不符：e2e 的 G3 诊断日志把它抓了
        // 出来（4 个位点全部误报警）。宽度口径统一由 [`point_bit_width`] 负责。
        Kind::Bool => matches!(bit_len, 1 | 8),
        other => usize::from(bit_len) == other.width() * 8,
    }
}

/// 一个方向（输入或输出）的映射表。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Mapping {
    slots: Vec<Slot>,
    len_bytes: usize,
}

impl Mapping {
    /// 由映射条目建表；任一非法条目 => 整体 `Err`（不做部分接受）。
    pub(crate) fn try_from_entries(entries: &[PdoEntry]) -> Result<Self, String> {
        let mut slots = Vec::with_capacity(entries.len());
        // 位偏移累加器（G1 的核心）：全程以「位」为单位，落地址时才除 8。
        let mut bit_off = 0usize;
        for (i, e) in entries.iter().copied().enumerate() {
            if e.bit_len == 0 {
                return Err(format!(
                    "PDO 映射条目 #{i} ({:#06x}:{:#04x}) 位宽为 0",
                    e.index, e.sub
                ));
            }
            if e.bit_len > 32 {
                return Err(format!(
                    "PDO 映射条目 #{i} ({:#06x}:{:#04x}) 位宽 {} 超出首版上限 32 \
                     （64 位/字符串对象未接线，见设计 §5-G4，不做静默截断）",
                    e.index, e.sub, e.bit_len
                ));
            }
            if !e.is_padding() && 2 <= e.bit_len && e.bit_len < 8 {
                return Err(format!(
                    "PDO 映射条目 #{i} ({:#06x}:{:#04x}) 位宽 {}： 本插件只支持 1 位 bool 与 8/16/32 位整字节对象， 无法表达 2..7 位的子字节整数字段（按位读会静默丢位）。",
                    e.index, e.sub, e.bit_len
                ));
            }
            let bit_run = e.bit_len < 8;
            // 整字节对象必须落在字节边界: 点表的 .bit 只对 bool 合法 (设计 4.3 闸 3),
            // pdi 层也只支持 "整字节对象从字节边界开始"。上游按连续位压缩排布
            // (configuration.rs:365,380), 因此 1 位 + 16 位这类映射会让 16 位对象从
            // bit 1 起 —— 无法表达, 只能显式拒绝。真实设备的映射表按 ETG 规则自带
            // padding, 极少触发; 触发时报文点名条目序号, 不静默给错位值。
            if !bit_run && !bit_off.is_multiple_of(8) {
                return Err(format!(
                    "PDO 映射条目 #{i} ({:#06x}:{:#04x}, {} 位) 起始于第 {bit_off} 位, 不在字节边界上: \
                     本插件的点表语法无法表达带位偏移的多字节对象 (需从站在映射表中以 \
                     0x0000:00 padding 对齐)。",
                    e.index, e.sub, e.bit_len
                ));
            }
            if !e.is_padding() {
                slots.push(Slot {
                    index: e.index,
                    sub: e.sub,
                    byte: bit_off / 8,
                    bit: bit_run.then_some((bit_off % 8) as u8),
                    bit_len: e.bit_len,
                });
            }
            bit_off += usize::from(e.bit_len);
        }
        Ok(Self {
            slots,
            len_bytes: bit_off.div_ceil(8),
        })
    }

    /// 建表（测试/内部用）：非法条目退化为空表，便于断言「拒绝」。
    #[must_use]
    #[cfg(test)]
    pub(crate) fn from_entries(entries: &[PdoEntry]) -> Self {
        Self::try_from_entries(entries).unwrap_or_default()
    }

    /// 表的字节长度（= 该方向 PDI 分段长度，供校验闸 2 使用）。
    #[cfg(test)]
    #[must_use]
    pub(crate) fn len_bytes(&self) -> usize {
        self.len_bytes
    }

    /// 全部可寻址对象。
    #[must_use]
    pub(crate) fn slots(&self) -> &[Slot] {
        &self.slots
    }

    /// 按对象索引 + 子索引查位。
    #[cfg(test)]
    #[must_use]
    pub(crate) fn find(&self, index: u16, sub: u8) -> Option<&Slot> {
        self.slots.iter().find(|s| s.index == index && s.sub == sub)
    }

    /// 判定一个点位（分段内 `byte` + 可选位号 + 位宽）落在哪个对象上。
    ///
    /// 这**不是**合法性闸门：PDI 是一段连续的过程数据镜像，对象边界只是 CoE/ESI 侧的
    /// 概念，跨对象读是合法的组合读法（见 `plan` 模块头）。它的用途是把「这个偏移读到的
    /// 到底是什么」讲清楚：现场报「这个点值不对」时，能一句话回答「它落在 0x6020:2 的
    /// 第 0 位」还是「它踩在 padding 上，那里根本没有对象」。
    #[must_use]
    pub(crate) fn place(&self, byte: usize, bit: Option<u8>, bit_len: u16) -> Placement {
        let Some(start) = byte
            .checked_mul(8)
            .and_then(|b| b.checked_add(usize::from(bit.unwrap_or(0))))
        else {
            return Placement::Outside;
        };
        let Some(end) = start.checked_add(usize::from(bit_len)) else {
            return Placement::Outside;
        };
        if end > self.len_bytes * 8 {
            return Placement::Outside;
        }
        for slot in &self.slots {
            let Some(s0) = slot_start(slot) else { continue };
            let Some(s1) = s0.checked_add(usize::from(slot.bit_len)) else {
                continue;
            };
            if s0 <= start && end <= s1 {
                return Placement::InObject {
                    index: slot.index,
                    sub: slot.sub,
                    byte: slot.byte,
                    bit: slot.bit,
                    bit_len: slot.bit_len,
                };
            }
        }
        if self
            .gaps()
            .iter()
            .any(|(g0, g1)| *g0 <= start && end <= *g1)
        {
            return Placement::Padding;
        }
        Placement::Straddle
    }

    /// 映射表里的 padding 区间（位坐标 `[start, end)`）。
    ///
    /// padding 条目（index=0）不进 `slots`，所以这里用「相邻槽位之间的空隙」复原——
    /// 真实设备的映射表正是靠这种条目把对象对齐到字节边界（KickCAT `PDO.cc:178` 对
    /// padding 同样 `bit_offset += bits`）。
    #[must_use]
    pub(crate) fn gaps(&self) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        let mut cursor = 0usize;
        for slot in &self.slots {
            let Some(s0) = slot_start(slot) else { continue };
            if s0 > cursor {
                out.push((cursor, s0));
            }
            cursor = cursor.max(s0.saturating_add(usize::from(slot.bit_len)));
        }
        if cursor < self.len_bytes * 8 {
            out.push((cursor, self.len_bytes * 8));
        }
        out
    }

    /// 接上同方向的下一张表（一个 SM 指派多个 PDO 时：耦合器 + 子模块）。
    ///
    /// 位坐标整体后移 `self.len_bytes * 8`：SM 内的条目是**连续位排布**（§4.2 打包规则，
    /// 已按两端源码核实），所以第二个 PDO 的对象起点紧接第一个的末尾。
    pub(crate) fn append(base: Self, more: &Self) -> Result<Self, String> {
        let shift = base.len_bytes * 8;
        let mut slots = base.slots.clone();
        for s in more.slots() {
            let start = s.byte * 8 + usize::from(s.bit.unwrap_or(0)) + shift;
            // 位号只有 1 位对象（bool）才有点表语法可表达（§4.3 闸 3）。拼接后若把
            // 多字节对象挤到非字节边界，写进 Slot 会让下游按整字节去读它、静默产出
            // 错值。显式拒绝，不降级 —— 与 `try_from_entries` 里同一条规则保持一致。
            if s.bit.is_none() && !start.is_multiple_of(8) {
                return Err(format!(
                    "拼接 PDO 时对象 {:#06x}:{:#04x}（{} 位）被挤到第 {} 位、不在字节边界上：\
                     本插件无法表达带位偏移的多字节对象",
                    s.index, s.sub, s.bit_len, start
                ));
            }
            slots.push(Slot {
                index: s.index,
                sub: s.sub,
                byte: start / 8,
                bit: s.bit.map(|_| (start % 8) as u8),
                bit_len: s.bit_len,
            });
        }
        let total_bits = shift + more.len_bytes * 8;
        Ok(Self {
            slots,
            len_bytes: total_bits.div_ceil(8),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(index: u16, sub: u8, bits: u16) -> PdoEntry {
        PdoEntry {
            index,
            sub,
            bit_len: bits,
        }
    }

    #[test]
    fn byte_aligned_entries_pack_in_order() {
        let m = Mapping::from_entries(&[e(0x6041, 2, 16), e(0x6041, 3, 16), e(0x6064, 0, 32)]);
        assert_eq!(
            m.slots(),
            &[
                Slot {
                    index: 0x6041,
                    sub: 2,
                    byte: 0,
                    bit: None,
                    bit_len: 16
                },
                Slot {
                    index: 0x6041,
                    sub: 3,
                    byte: 2,
                    bit: None,
                    bit_len: 16
                },
                Slot {
                    index: 0x6064,
                    sub: 0,
                    byte: 4,
                    bit: None,
                    bit_len: 32
                },
            ]
        );
        assert_eq!(m.len_bytes(), 8);
    }

    #[test]
    fn sub_byte_entries_share_a_byte_lsb_first() {
        // 8 个单点位（EL1008 形态）压进 1 字节，bit 号 0..=7 递增。
        let entries: Vec<PdoEntry> = (0..8).map(|i| e(0x60FD, 1 + i as u8, 1)).collect();
        let m = Mapping::from_entries(&entries);
        assert_eq!(m.slots().len(), 8);
        for (i, s) in m.slots().iter().enumerate() {
            assert_eq!(s.byte, 0, "第 {i} 位仍在第 0 字节");
            assert_eq!(s.bit, Some(i as u8), "LSB-first: 第 {i} 个条目落在 bit{i}");
        }
        assert_eq!(m.len_bytes(), 1);
    }

    #[test]
    fn padding_entry_consumes_bits_but_is_not_addressable() {
        // 0x0000:00 padding（EL 模块常见）：占位，不产生可寻址对象。
        let m = Mapping::from_entries(&[e(0x60FD, 1, 1), e(0x0000, 0, 7), e(0x6042, 0, 16)]);
        assert_eq!(m.slots().len(), 2, "padding 不产生点位");
        assert_eq!(m.slots()[0].bit, Some(0));
        assert_eq!(m.slots()[1].byte, 1);
        assert_eq!(m.len_bytes(), 3);
    }

    #[test]
    fn zero_and_oversized_entries_reject_the_whole_table() {
        assert!(
            Mapping::try_from_entries(&[e(0x6040, 0, 0)]).is_err(),
            "0 位必须拒"
        );
        let err = Mapping::try_from_entries(&[e(0x6040, 0, 64)]).expect_err("64 位必须拒");
        assert!(err.contains("64"), "错误要写明代价: {err}");
        // 整体拒绝：不允许只保留前面合法的部分（部分接受 = 后面全部错位）。
        assert_eq!(
            Mapping::from_entries(&[e(0x6041, 2, 16), e(0x6040, 0, 64)]),
            Mapping::default()
        );
    }
    #[test]
    fn lookup_by_object() {
        let m = Mapping::from_entries(&[e(0x6041, 2, 16), e(0x60FD, 1, 1)]);
        assert_eq!(m.find(0x6041, 2).map(|s| s.byte), Some(0));
        assert_eq!(m.find(0x60FD, 1).and_then(|s| s.bit), Some(0));
        assert!(m.find(0x60FD, 2).is_none());
        assert!(m.find(0x0000, 0).is_none());
    }
    #[test]
    fn width_helpers() {
        assert_eq!(kind_for_width(1), Some(Kind::Bool));
        assert_eq!(kind_for_width(7), Some(Kind::Bool));
        assert_eq!(kind_for_width(8), Some(Kind::U8));
        assert_eq!(kind_for_width(16), Some(Kind::U16));
        assert_eq!(kind_for_width(32), Some(Kind::U32));
        assert_eq!(kind_for_width(0), None);
        assert_eq!(kind_for_width(64), None);
        assert!(kind_matches_width(Kind::I16, 16));
        assert!(kind_matches_width(Kind::F32, 32));
        assert!(!kind_matches_width(Kind::U32, 16));
        assert!(!kind_matches_width(Kind::U16, 8));
    }
    #[test]
    fn realistic_mixed_input_layout() {
        let mut entries: Vec<PdoEntry> = (0..8).map(|i| e(0x60FD, 1 + i as u8, 1)).collect();
        entries.push(e(0x2000, 1, 16));
        entries.push(e(0x2000, 2, 32));
        let m = Mapping::try_from_entries(&entries).unwrap();
        assert_eq!(m.slots()[7].bit, Some(7));
        assert_eq!(m.slots()[8].byte, 1);
        assert_eq!(m.slots()[9].byte, 3);
        assert_eq!(m.len_bytes(), 7);
    }
    #[test]
    fn unaligned_multibyte_is_rejected_not_padded() {
        let a = [e(0x60FD, 1, 1), e(0x60FD, 2, 1), e(0x6040, 0, 16)];
        let err = Mapping::try_from_entries(&a).expect_err("must reject");
        assert!(err.contains("#2"));
        assert!(err.contains("0x6040"));
        assert!(err.contains("padding"));
        let b = [e(0x60FD, 1, 1), e(0x606A, 0, 32)];
        assert_eq!(Mapping::from_entries(&b), Mapping::default());
    }

    #[test]
    fn sub_byte_multi_bit_field_is_rejected() {
        // 3 位字段：Kind::Bool 只读单位，放行就是静默丢位。
        let err = Mapping::try_from_entries(&[e(0x2001, 1, 3)])
            .expect_err("3-bit field must be rejected");
        assert!(err.contains("2..7"), "msg: {err}");
        // padding 不受此限：它恰恰用 6 位表达对齐。
        let ok = [e(0x60FD, 1, 1), e(0x0000, 0, 7), e(0x6040, 0, 16)];
        assert!(Mapping::try_from_entries(&ok).is_ok());
    }
    #[test]
    fn place_maps_the_real_fixture_bit_layout() {
        let m = Mapping::try_from_entries(&[
            e(0x6020, 1, 16),
            e(0x6020, 2, 1),
            e(0, 0, 6),
            e(0x6020, 4, 1),
        ])
        .expect("valid mapping");
        assert_eq!(m.len_bytes(), 3);
        assert_eq!(
            m.place(0, None, 16),
            Placement::InObject {
                index: 0x6020,
                sub: 1,
                byte: 0,
                bit: None,
                bit_len: 16
            }
        );
        assert_eq!(
            m.place(2, Some(0), 1),
            Placement::InObject {
                index: 0x6020,
                sub: 2,
                byte: 2,
                bit: Some(0),
                bit_len: 1
            }
        );
        assert_eq!(
            m.place(2, Some(7), 1),
            Placement::InObject {
                index: 0x6020,
                sub: 4,
                byte: 2,
                bit: Some(7),
                bit_len: 1
            }
        );
        assert_eq!(m.place(2, Some(3), 1), Placement::Padding);
        assert_eq!(m.gaps(), vec![(17, 23)]);
        assert_eq!(m.place(3, None, 1), Placement::Outside);
    }

    #[test]
    fn point_bit_width_matches_the_read_path_convention() {
        // 诊断与取数的口径必须一致：位点 = 1 位，整字节点 = 8×字节宽。
        assert_eq!(point_bit_width(Some(0), Kind::Bool), 1);
        assert_eq!(point_bit_width(Some(7), Kind::Bool), 1);
        assert_eq!(point_bit_width(None, Kind::Bool), 8);
        assert_eq!(point_bit_width(None, Kind::U8), 8);
        assert_eq!(point_bit_width(None, Kind::I16), 16);
        assert_eq!(point_bit_width(None, Kind::U32), 32);
        assert_eq!(point_bit_width(None, Kind::F32), 32);
        // 这条锁住的是 e2e 曾经踩过的坑：bool 位点按 8 位算会把 place() 引向误报。
        assert_ne!(point_bit_width(Some(0), Kind::Bool), 8);
    }
    #[test]
    fn bool_accepts_both_bit_and_byte_mappings() {
        // 位级 bool（1 位）与整字节 bool（8 位）都是合法映射。早先只认 8 位，
        // 于是 e2e 里每个**正确**的位点都被判成类型不符并报警（4 条误报）。
        // 2 位不是 bool 的合法宽度：G4b 在建表期就拒绝 2..7 位条目。
        assert!(kind_matches_width(Kind::Bool, 1));
        assert!(kind_matches_width(Kind::Bool, 8));
        assert!(!kind_matches_width(Kind::Bool, 2));
        assert!(kind_matches_width(Kind::U16, 16));
        assert!(!kind_matches_width(Kind::U16, 8));
    }
}
