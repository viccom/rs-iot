//! 点表装配（T4）：展开后的设备点表 → 每设备的点位 + 写索引 + 拒绝清单。
//!
//! 设计依据：§4.2 语法、§4.3 闸 1/2/3/4/5、§4.5（回退不得静默）。
//!
//! ## 为什么按从站记账、按设备聚合
//!
//! EtherCAT 的点位归属由**从站索引**决定而非设备 id：一台逻辑设备可以横跨多个
//! 从站（耦合器 + 端子模块），一个从站也可能被两台设备引用（少见但合法）。因此
//! 这里保留 `addr.slave` 做定位与边界校验，投递时再按 devid 聚合成 Sample。
//!
//! ## 映射表不参与「点必须落在单个对象内」的判定
//!
//! 我最初打算用 G3 推导出的对象表去拒绝跨对象的字节区间，那是**错的**：PDI 是一段
//! 连续的过程数据镜像，对象边界只是 CoE/ESI 侧的概念，不构成总线可读性的限制。
//! §4.3 闸 2 也只要求「不越出该从站分段」；把跨对象判成非法会拒掉用户有意为之的
//! 组合读法（例如把相邻两个 u8 当一个 u16 读），那属于点表建模问题而非协议违规。
//! 映射表的真正用途是三件事：给出分段长度（喂闸 2）、给 bool 定位位号、以及在
//! 诊断文本里说出「这个偏移对应哪个对象」。

use std::collections::BTreeMap;

use super::address::{self, Addr, Kind, Segment};
use crate::model::expand::WriteAcl;
use crate::model::types::TagRw;
use crate::types::DeviceSpec;

/// 一个已解析的采集/可写点。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Point {
    /// 上报字段名（label 优先，回退 value）。
    pub(crate) field: String,
    /// 点位原文地址（写索引与错误信息用）。
    pub(crate) raw: String,
    /// 解析后的地址。
    pub(crate) addr: Addr,
    /// 点表声明的类型。
    pub(crate) kind: Kind,
}

/// 一台设备的点位集合。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DevPoints {
    pub(crate) devid: String,
    pub(crate) points: Vec<Point>,
}

/// 装配产物。
///
/// `Clone` 是重连路径需要的：每「代」（新一代 `MainDevice`）拿一份干净点表，上一代被
/// 拓扑闸拒掉的点在这一代重新评估，不做跨代永久丢弃。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Plan {
    /// 通过全部闸的点位（按设备）。
    pub(crate) devices: Vec<DevPoints>,
    /// 被拒绝的点位：(原文地址, 原因)。非空 ⇒ 调用方必须告警 + 计数，
    /// 绝不允许静默丢点（§4.5）。
    pub(crate) rejected: Vec<(String, String)>,
}

/// 解析全部点位并跑**语法闸**（闸 3/4/5 中纯语法的部分 + 前缀检查）。
///
/// 需要拓扑的闸 1/2 由 [`Self::check_topology`] 在发现从站之后再跑一次：
/// 装配期还不知道总线上有几个从站、每个从站多少字节。
#[must_use]
pub(crate) fn parse_points(expanded: &[DeviceSpec], inst_id: &str) -> Plan {
    let mut plan = Plan::default();
    for dev in expanded {
        let mut points = Vec::with_capacity(dev.children.len());
        for c in &dev.children {
            let field = if c.label.is_empty() {
                c.value.clone()
            } else {
                c.label.clone()
            };
            match address::parse_with_fallback(&c.value, &c.r#type) {
                Ok(addr) => {
                    // §4.5：addr 自带类型与模型 type 不一致要能观测到，不静默择一。
                    if let Some(w) = address::type_conflict(&c.value, &c.r#type) {
                        tracing::warn!("[ethercatClient] inst {inst_id} 点位 '{field}': {w}");
                    }
                    let kind = match addr {
                        Addr::Pdo { kind, .. } | Addr::Sdo { kind, .. } => kind,
                    };
                    points.push(Point {
                        field,
                        raw: c.value.clone(),
                        addr,
                        kind,
                    });
                }
                Err(e) => {
                    tracing::warn!(
                        "[ethercatClient] inst {inst_id} dev {} 点位 '{field}' 地址 '{}' \
                         类型 '{}' 非法，跳过: {e}",
                        dev.value,
                        c.value,
                        c.r#type
                    );
                    plan.rejected.push((c.value.clone(), e));
                }
            }
        }
        plan.devices.push(DevPoints {
            devid: dev.value.clone(),
            points,
        });
    }
    plan
}

/// 跑需要拓扑的闸 1/2：slave 在范围内、`byte + width` 不越出该从站分段。
///
/// 拒绝而不是夹取：越界读写会碰到邻居从站的字节，那是静默的错值。
pub(crate) fn check_topology(plan: &mut Plan, topology: &[Segment]) {
    let mut kept: Vec<DevPoints> = Vec::with_capacity(plan.devices.len());
    let mut rejected = std::mem::take(&mut plan.rejected);
    for dev in std::mem::take(&mut plan.devices) {
        let mut points = Vec::with_capacity(dev.points.len());
        for p in dev.points {
            match address::validate_against_topology(&p.addr, &p.raw, topology) {
                Ok(()) => points.push(p),
                Err(e) => {
                    tracing::warn!("[ethercatClient] dev {} 点位被拒: {e}", dev.devid);
                    rejected.push((p.raw, e));
                }
            }
        }
        if !points.is_empty() {
            kept.push(DevPoints {
                devid: dev.devid,
                points,
            });
        }
    }
    plan.devices = kept;
    plan.rejected = rejected;
}

/// 写命令反查索引（指南 §4.6 双契约里的 tag 形态）。
///
/// 只做 tag 反查：`address` 形态的点表地址自带类型段（`ecat:0:o:0:f32`），可以直接
/// `address::parse` 出类型，不需要索引；只有 HMI 的 `{tag,value}` 形态必须反查，
/// 而反查的危险是「同名多点」，所以这里的核心是**歧义必须报错而不是挑一个**。
#[derive(Debug, Default)]
pub(crate) struct WriteIndex {
    entries: Vec<(String, Point, TagRw)>,
    by_tag: BTreeMap<String, Vec<usize>>,
}

impl WriteIndex {
    #[must_use]
    pub(crate) fn build(plan: &Plan, acl: &WriteAcl) -> Self {
        let mut idx = Self::default();
        for dev in &plan.devices {
            for p in &dev.points {
                let i = idx.entries.len();
                let rw = acl.get(&dev.devid, &p.field).unwrap_or(TagRw::Rw);
                idx.entries.push((dev.devid.clone(), p.clone(), rw));
                idx.by_tag.entry(p.field.clone()).or_default().push(i);
            }
        }
        idx
    }

    /// 按 devid + tag 解析；devid 内重名或全表多义一律报错，不猜（§4.6）。
    pub(crate) fn resolve_tag(&self, devid: &str, tag: &str) -> Result<&Point, String> {
        let hits = self.by_tag.get(tag).map(Vec::as_slice).unwrap_or(&[]);
        if hits.is_empty() {
            return Err(format!(
                "写命令 tag '{tag}' 在设备 {devid} 与全表均无此点位"
            ));
        }
        let local: Vec<usize> = hits
            .iter()
            .copied()
            .filter(|&i| self.entries[i].0 == devid)
            .collect();
        let pick = match local.as_slice() {
            [i] => *i,
            [] if hits.len() == 1 => hits[0],
            [] => {
                return Err(format!(
                    "写命令 tag '{tag}' 在设备 {devid} 不存在，全表有 {} 处同名，无法确定目标",
                    hits.len()
                ))
            }
            many => {
                return Err(format!(
                    "写命令 tag '{tag}' 在设备 {devid} 有 {} 处重名点位，无法确定目标",
                    many.len()
                ))
            }
        };
        if self.entries[pick].2 == TagRw::R {
            return Err(format!(
                "写命令 tag '{tag}' 在设备 {} 为只读（rw=r），拒绝写入",
                self.entries[pick].0
            ));
        }
        Ok(&self.entries[pick].1)
    }

    /// 原始地址形态的只读门禁：已登记点全部 rw=r 则拒；未登记地址按兼容放行。
    pub(crate) fn check_raw(&self, raw: &str) -> Result<(), String> {
        let mut saw = false;
        for (_, p, rw) in &self.entries {
            if p.raw == raw {
                saw = true;
                if *rw == TagRw::Rw {
                    return Ok(());
                }
            }
        }
        if saw {
            Err(format!("写命令地址 '{raw}' 为只读（rw=r），拒绝写入"))
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ChildSpec;

    fn child(label: &str, value: &str, ty: &str) -> ChildSpec {
        ChildSpec {
            label: label.into(),
            value: value.into(),
            r#type: ty.into(),
            props: None,
        }
    }

    fn dev(devid: &str, children: Vec<ChildSpec>) -> DeviceSpec {
        DeviceSpec {
            label: String::new(),
            value: devid.into(),
            children,
            slave_id: None,
        }
    }

    #[test]
    fn field_name_prefers_label_then_value() {
        let p = parse_points(
            &[dev(
                "d1",
                vec![
                    child("温度", "ecat:0:i:0:u16", "u16"),
                    child("", "ecat:0:i:2:u16", "u16"),
                ],
            )],
            "i1",
        );
        assert_eq!(p.devices[0].points[0].field, "温度");
        assert_eq!(
            p.devices[0].points[1].field, "ecat:0:i:2:u16",
            "无 label 回退 value"
        );
        assert!(p.rejected.is_empty());
    }

    #[test]
    fn bad_addr_is_rejected_not_dropped_silently() {
        // §4.5：非 ecat: 前缀/坏语法必须进拒绝清单（调用方据此告警+计数）。
        let p = parse_points(
            &[dev(
                "d1",
                vec![
                    child("ok", "ecat:0:i:0:u16", "u16"),
                    child("bad", "holding:0:u16", "u16"),
                    child("bit", "ecat:0:i:0:bool", "bool"),
                ],
            )],
            "i1",
        );
        assert_eq!(p.devices[0].points.len(), 1);
        assert_eq!(p.rejected.len(), 2, "两个坏点都要被记录: {:?}", p.rejected);
        assert!(p.rejected.iter().any(|(raw, _)| raw == "holding:0:u16"));
        assert!(p.rejected.iter().any(|(raw, _)| raw == "ecat:0:i:0:bool"));
    }

    #[test]
    fn fallback_type_segment_accepted() {
        // 地址省类型段、模型 type 提供 -> 合法装配。
        let p = parse_points(&[dev("d1", vec![child("t", "ecat:1:o:4", "f32")])], "i1");
        assert_eq!(p.devices[0].points.len(), 1);
        assert_eq!(p.devices[0].points[0].kind, Kind::F32);
        assert!(p.rejected.is_empty());
    }

    #[test]
    fn topology_gate_moves_points_into_rejected() {
        let mut p = parse_points(
            &[dev(
                "d1",
                vec![
                    child("a", "ecat:0:i:0:u16", "u16"),
                    child("b", "ecat:3:i:0:u16", "u16"),
                    child("c", "ecat:0:i:6:u32", "u32"),
                ],
            )],
            "i1",
        );
        assert_eq!(p.devices[0].points.len(), 3, "装配期还不知道拓扑");
        check_topology(
            &mut p,
            &[Segment {
                input_len: 8,
                output_len: 0,
            }],
        );
        assert_eq!(p.devices[0].points.len(), 1, "只剩合法的那个");
        assert_eq!(p.rejected.len(), 2, "{:?}", p.rejected);
        assert!(p
            .rejected
            .iter()
            .any(|(r, e)| r == "ecat:3:i:0:u16" && e.contains("slave 3")));
        assert!(
            p.rejected.iter().any(|(r, _)| r == "ecat:0:i:6:u32"),
            "byte6+4=10 > 8 越界"
        );
    }

    #[test]
    fn device_with_all_points_rejected_disappears() {
        let mut p = parse_points(&[dev("d1", vec![child("x", "ecat:9:i:0:u8", "u8")])], "i1");
        check_topology(
            &mut p,
            &[Segment {
                input_len: 1,
                output_len: 1,
            }],
        );
        assert!(p.devices.is_empty(), "全被拒的设备不再出现在投递面");
        assert_eq!(p.rejected.len(), 1);
    }

    #[test]
    fn write_index_resolves_tag_scoped_by_devid() {
        let p = parse_points(
            &[
                dev("d1", vec![child("set", "ecat:0:o:0:u16", "u16")]),
                dev("d2", vec![child("set", "ecat:1:o:0:u16", "u16")]),
            ],
            "i1",
        );
        let idx = WriteIndex::build(&p, &WriteAcl::default());
        assert_eq!(idx.resolve_tag("d1", "set").unwrap().raw, "ecat:0:o:0:u16");
        assert_eq!(idx.resolve_tag("d2", "set").unwrap().raw, "ecat:1:o:0:u16");
        assert!(
            idx.resolve_tag("d3", "set").is_err(),
            "未知设备要报错而非猜一个"
        );
        assert!(idx.resolve_tag("d1", "nope").is_err());
    }

    /// T2.4：rw=r 的 tag 与原始地址都拒写。
    #[test]
    fn write_index_rejects_readonly_tag_and_raw() {
        let p = parse_points(
            &[dev("d1", vec![child("set", "ecat:0:o:0:u16", "u16")])],
            "i1",
        );
        let mut acl = WriteAcl::default();
        acl.insert("d1", "set", TagRw::R);
        let idx = WriteIndex::build(&p, &acl);
        assert!(idx.resolve_tag("d1", "set").unwrap_err().contains("rw=r"));
        assert!(idx
            .check_raw("ecat:0:o:0:u16")
            .unwrap_err()
            .contains("rw=r"));
        assert!(idx.check_raw("ecat:9:o:0:u16").is_ok(), "未登记地址放行");
    }

    #[test]
    fn extracts_only_sdo_points_with_all_fields() {
        let plan = parse_points(
            &[DeviceSpec {
                label: String::new(),
                value: "d1".into(),
                slave_id: None,
                children: vec![
                    child("pdo_bit", "ecat:0:i:2.0:bool", "bool"),
                    child("sdo_rw", "ecat:1:sdo:0x2000:0:u32", "u32"),
                    child("sdo_ro", "ecat:2:sdo:0x1000:0:i16:ro", "i16"),
                ],
            }],
            "i1",
        );
        assert_eq!(
            sdo_points(&plan),
            vec![
                SdoPoint {
                    devid: "d1".into(),
                    field: "sdo_rw".into(),
                    slave: 1,
                    index: 0x2000,
                    sub: 0,
                    kind: Kind::U32,
                    read_only: false,
                },
                SdoPoint {
                    devid: "d1".into(),
                    field: "sdo_ro".into(),
                    slave: 2,
                    index: 0x1000,
                    sub: 0,
                    kind: Kind::I16,
                    read_only: true,
                },
            ],
            "过程数据点不得混进 SDO 列表；:ro 标记必须带出来"
        );
    }

    #[test]
    fn rejected_points_do_not_become_sdo_points() {
        // 被语法闸拒掉的点已经不在 plan.devices 里 ⇒ 不该出现在轮询列表（否则会去读一个
        // 点表里根本没通过的地址）。
        let plan = parse_points(
            &[DeviceSpec {
                label: String::new(),
                value: "d1".into(),
                slave_id: None,
                children: vec![child("bad", "modbus:0:holding:0", "u16")],
            }],
            "i1",
        );
        assert!(!plan.rejected.is_empty());
        assert!(sdo_points(&plan).is_empty());
    }

    #[test]
    fn keeps_device_ordering_for_stable_poll_schedule() {
        // 轮询顺序必须稳定（按点表顺序），否则同一批点在两代之间换了顺序，
        // 「第 N 次轮询读到什么」就不可复现，e2e 的时间窗会莫名抖动。
        let plan = parse_points(
            &[
                DeviceSpec {
                    label: String::new(),
                    value: "a".into(),
                    slave_id: None,
                    children: vec![child("a1", "ecat:0:sdo:0x2001:0:u8", "u8")],
                },
                DeviceSpec {
                    label: String::new(),
                    value: "b".into(),
                    slave_id: None,
                    children: vec![child("b1", "ecat:0:sdo:0x2002:0:u8", "u8")],
                },
            ],
            "i1",
        );
        let got: Vec<(String, u16)> = sdo_points(&plan)
            .into_iter()
            .map(|p| (p.devid, p.index))
            .collect();
        assert_eq!(
            got,
            vec![("a".to_string(), 0x2001), ("b".to_string(), 0x2002)]
        );
    }
}

// ============================ SDO 点提取（T6 读路径）============================

/// 一个慢速通道（CoE SDO）点。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SdoPoint {
    /// 归属设备（投递时按 devid 聚合）。
    pub(crate) devid: String,
    /// 上报字段名。
    pub(crate) field: String,
    /// 从站索引。
    pub(crate) slave: u16,
    /// 对象索引。
    pub(crate) index: u16,
    /// 子索引。
    pub(crate) sub: u8,
    /// 线格式类型。
    pub(crate) kind: Kind,
    /// 点表声明了 `:ro`（拒写，但仍可读）。
    pub(crate) read_only: bool,
}

/// 取出全部 SDO 点（过程数据点不在此列）。
///
/// 为什么要单独提出来：SDO 走邮箱、不能进 1 ms 节拍，所以它的取数节奏与 PDO 完全不同
/// （`sdo_poll_ms`，缺省 0 = 不轮询）。把「哪些点要轮询」算一次而不是每拍扫描点表，
/// 也让 `sdo_poll_ms=0` 的行为在类型层面显式化——那时这些点压根不参与投递。
#[must_use]
pub(crate) fn sdo_points(plan: &Plan) -> Vec<SdoPoint> {
    let mut out = Vec::new();
    for dev in &plan.devices {
        for p in &dev.points {
            if let Addr::Sdo {
                slave,
                index,
                sub,
                kind,
                read_only,
            } = p.addr
            {
                out.push(SdoPoint {
                    devid: dev.devid.clone(),
                    field: p.field.clone(),
                    slave,
                    index,
                    sub,
                    kind,
                    read_only,
                });
            }
        }
    }
    out
}
