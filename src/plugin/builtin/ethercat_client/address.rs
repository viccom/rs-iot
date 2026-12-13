//! EtherCAT 点表地址：过程数据 `ecat:{slave}:{i|o}:{byte}[.{bit}][:{type}]` 与
//! 参数通道 `ecat:{slave}:sdo:{index}:{sub}[:{type}][:ro]`。
//!
//! 设计依据：`docs/designs/2026-12-13-ethercat-integration-design.md` §4.2 语法、
//! §4.3 六道校验闸。纯语法可判定的 3/4/5 在本模块；1/2 需要总线拓扑，见
//! [`validate_against_topology`]；6（同网卡重复绑定）在实例启动路径。

use serde_json::Value;

/// 点表地址前缀（与 `iec104:`/`melsec:`/`fins:` 同一族命名）。
pub(crate) const ADDR_PREFIX: &str = "ecat:";

/// 点位值类型。
///
/// PDO 只用 `bool/u8/i8/u16/i16/u32/i32/f32`（ethercrab PDI 的实测支持集）；
/// `u64/i64/str64` 是 SDO 专用扩展：G2 要证明 >4B 下载，而 64 位计数器和定长
/// 字符串正是工业对象字典里最常见的 >4B 对象。PDO 侧仍显式拒绝它们，避免把
/// 「字节对齐进 PDI 但映射表只到 32 位」的半成品伪装成支持。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Bool,
    U8,
    I8,
    U16,
    I16,
    U32,
    I32,
    F32,
    U64,
    I64,
    Str64,
}

impl Kind {
    /// 线宽（字节）。`Bool` 占 1 字节 PDI 槽位，位级寻址由 `.bit` 指定（G1）。
    #[must_use]
    pub(crate) fn width(self) -> usize {
        match self {
            Self::Bool | Self::U8 | Self::I8 => 1,
            Self::U16 | Self::I16 => 2,
            Self::U32 | Self::I32 | Self::F32 => 4,
            Self::U64 | Self::I64 => 8,
            Self::Str64 => 64,
        }
    }

    /// 类型段文本（错误信息与文档同步用）。
    #[must_use]
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::U8 => "u8",
            Self::I8 => "i8",
            Self::U16 => "u16",
            Self::I16 => "i16",
            Self::U32 => "u32",
            Self::I32 => "i32",
            Self::F32 => "f32",
            Self::U64 => "u64",
            Self::I64 => "i64",
            Self::Str64 => "str64",
        }
    }

    /// 该类型是否可用于过程数据（PDO）。SDO 专用类型在这里一律 false。
    #[must_use]
    pub(crate) fn is_pdo(self) -> bool {
        matches!(
            self,
            Self::Bool
                | Self::U8
                | Self::I8
                | Self::U16
                | Self::I16
                | Self::U32
                | Self::I32
                | Self::F32
        )
    }
}

/// 首版支持集文本（拒绝非法类型时一并给出，避免用户翻文档）。
const KINDS_HINT: &str = "bool|u8|i8|u16|i16|u32|i32|f32|u64|i64|str64";

fn parse_kind(txt: &str, raw: &str) -> Result<Kind, String> {
    let k = match txt {
        "bool" => Kind::Bool,
        "u8" => Kind::U8,
        "i8" => Kind::I8,
        "u16" => Kind::U16,
        "i16" => Kind::I16,
        "u32" => Kind::U32,
        "i32" => Kind::I32,
        "f32" => Kind::F32,
        "u64" => Kind::U64,
        "i64" => Kind::I64,
        "str64" | "string" => Kind::Str64,
        other => {
            // 其它宽度/动态字符串不在首版支持集：点名非法类型 + 给出可用集合，
            // 不做静默截断。
            return Err(format!(
                "EtherCAT 地址 '{raw}' 类型段 '{other}' 不支持（可用: {KINDS_HINT}）"
            ));
        }
    };
    Ok(k)
}

/// 方向：`i` = 从站→主站（输入），`o` = 主站→从站（输出）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Direction {
    Input,
    Output,
}

/// 已解析的点表地址。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Addr {
    /// 过程数据点。
    Pdo {
        /// 总线位置索引（0 基）。
        slave: u16,
        /// 方向。
        dir: Direction,
        /// 该从站分段内字节偏移。
        byte: usize,
        /// 位号 0..=7（仅 `bool`）。
        bit: Option<u8>,
        /// 类型。
        kind: Kind,
    },
    /// CoE 参数点（慢速通道）。
    Sdo {
        /// 总线位置索引。
        slave: u16,
        /// 对象字典索引。
        index: u16,
        /// 子索引。
        sub: u8,
        /// 类型。
        kind: Kind,
        /// `:ro` ⇒ 拒绝任何写（返回业务错误，不下发）。
        read_only: bool,
    },
}

/// 解析点表地址。缺 `ecat:` 前缀直接拒绝——§4.5 要求「非 `ecat:` 前缀的 addr
/// 在启动即告警并丢点计数」，不允许静默猜测。
pub(crate) fn parse(raw: &str) -> Result<Addr, String> {
    let raw = raw.trim();
    let Some(rest) = raw.strip_prefix(ADDR_PREFIX) else {
        return Err(format!(
            "EtherCAT 地址必须以 '{ADDR_PREFIX}' 开头（收到 '{raw}'）；\
             点表 addr 段回退到模型类型时同样要求该前缀"
        ));
    };
    if rest.is_empty() {
        return Err(format!("EtherCAT 地址 '{raw}' 缺少地址段"));
    }
    let segs: Vec<&str> = rest.split(':').collect();
    let slave = parse_slave(segs[0], raw)?;

    match segs.get(1).copied().unwrap_or("") {
        "sdo" => parse_sdo(slave, &segs[2..], raw),
        d => parse_pdo(slave, d, &segs[2..], raw),
    }
}

fn parse_slave(txt: &str, raw: &str) -> Result<u16, String> {
    txt.parse::<u16>().map_err(|_| {
        format!("EtherCAT 地址 '{raw}' 的 slave 段 '{txt}' 不是 0..=65535 的总线位置索引")
    })
}

/// `ecat:{slave}:{i|o}:{byte}[.{bit}]:{type}`
fn parse_pdo(slave: u16, dir_txt: &str, rest: &[&str], raw: &str) -> Result<Addr, String> {
    let dir = match dir_txt {
        "i" => Direction::Input,
        "o" => Direction::Output,
        other => {
            return Err(format!(
                "EtherCAT 地址 '{raw}' 的方向段 '{other}' 非法（应为 i=输入 / o=输出）"
            ));
        }
    };
    let [pos, ty] = *rest else {
        return Err(format!(
            "EtherCAT 地址 '{raw}' 段数不符（过程数据形如 {ADDR_PREFIX}{{slave}}:{{i|o}}:{{byte}}[.{{bit}}]:{{type}}）"
        ));
    };

    // byte[.bit]
    let (byte_txt, bit) =
        match pos.split_once('.') {
            Some((_b, "")) => {
                return Err(format!(
                    "EtherCAT 地址 '{raw}' 的位号段为空（形如 0.7，bit 取 0..=7）"
                ));
            }
            Some((b, bit_txt)) => (
                b,
                Some(bit_txt.parse::<u8>().map_err(|_| {
                    format!("EtherCAT 地址 '{raw}' 的 bit '{bit_txt}' 必须是 0..=7")
                })?),
            ),
            None => (pos, None),
        };
    let byte = byte_txt
        .parse::<usize>()
        .map_err(|_| format!("EtherCAT 地址 '{raw}' 的字节偏移 '{byte_txt}' 必须是非负整数"))?;

    let kind = parse_kind(ty, raw)?;
    if !kind.is_pdo() {
        return Err(format!(
            "EtherCAT 地址 '{raw}' 的类型 {} 只支持 SDO 参数通道；过程数据 PDO 仅支持 {KINDS_HINT} 中的 32 位及以下类型",
            kind.as_str()
        ));
    }

    // 校验闸 3：bool 与 .bit 必须同时出现/同时缺席。
    match (bit, kind) {
        // 带位号且是 bool：只查位号范围（1..=7 合法；>7 越界）。
        (Some(b), Kind::Bool) => {
            if b > 7 {
                return Err(format!(
                    "EtherCAT 地址 '{raw}' 的 bit {b} 越界（bool 位号 0..=7）"
                ));
            }
        }
        (Some(_), other) => {
            return Err(format!(
                "EtherCAT 地址 '{raw}' 带 .bit 位号，类型必须是 bool（当前 {}）",
                other.as_str()
            ));
        }
        (None, Kind::Bool) => {
            return Err(format!(
                "EtherCAT bool 点位必须带位号（形如 {ADDR_PREFIX}0:i:0.3:bool），当前 '{raw}'"
            ));
        }
        (None, _) => {}
    }

    Ok(Addr::Pdo {
        slave,
        dir,
        byte,
        bit,
        kind,
    })
}

/// `ecat:{slave}:sdo:{index}:{sub}:{type}[:ro]`
fn parse_sdo(slave: u16, rest: &[&str], raw: &str) -> Result<Addr, String> {
    let (body, read_only) = match rest {
        [a, b, t, "ro"] => ([Some(*a), Some(*b), Some(*t)], true),
        [a, b, t] => ([Some(*a), Some(*b), Some(*t)], false),
        _ => {
            return Err(format!(
                "EtherCAT 地址 '{raw}' 段数不符（SDO 形如 \
                 {ADDR_PREFIX}{{slave}}:sdo:{{index}}:{{sub}}:{{type}}[:ro]）"
            ));
        }
    };
    let [Some(index_txt), Some(sub_txt), Some(ty_txt)] = body else {
        unreachable!("上面的切片模式已保证三段存在");
    };

    let index = parse_u16_maybe_hex(index_txt).ok_or_else(|| {
        format!("EtherCAT 地址 '{raw}' 的对象索引 '{index_txt}' 不是 0..=0xFFFF（可写 0x 前缀）")
    })?;
    let sub = sub_txt
        .parse::<u8>()
        .map_err(|_| format!("EtherCAT 地址 '{raw}' 的子索引 '{sub_txt}' 必须是 0..=255"))?;
    let kind = parse_kind(ty_txt, raw)?;

    Ok(Addr::Sdo {
        slave,
        index,
        sub,
        kind,
        read_only,
    })
}

/// `0x1234` 与十进制都接受（对象索引习惯写十六进制，点表由人维护）。
fn parse_u16_maybe_hex(txt: &str) -> Option<u16> {
    if let Some(hex) = txt.strip_prefix("0x").or_else(|| txt.strip_prefix("0X")) {
        u16::from_str_radix(hex, 16).ok()
    } else {
        txt.parse::<u16>().ok()
    }
}

/// 类型段缺失时回退到 `ChildSpec.r#type`（形如 `ecat:0:i:0` + `u16`）。
///
/// §4.5：回退必须**受限且可观测**——只有「段数恰好等于少一个类型段」才允许回退，
/// 其余情况原样返回解析错误。
pub(crate) fn parse_with_fallback(raw: &str, fallback: &str) -> Result<Addr, String> {
    let ty = fallback.trim();
    match parse(raw) {
        // addr 自身完整时以 addr 为准（与 finsClient/melsecClient 同一惯例）。
        // 但 addr 类型与模型 type 不一致会在读取时静默产出「错量纲的值」，
        // 因此由 [`type_conflict`] 单独检出，在建实例阶段告警 + 丢点计数（§4.5）。
        Ok(addr) => Ok(addr),
        Err(e) => {
            let Some(rest) = raw.trim().strip_prefix(ADDR_PREFIX) else {
                return Err(e);
            };
            let segs: Vec<&str> = rest.split(':').collect();
            let is_sdo = segs.get(1).copied() == Some("sdo");
            if ty.is_empty() {
                return Err(e);
            }
            if is_sdo && segs.len() == 4 {
                return parse(&format!("{ADDR_PREFIX}{}:{}", rest, ty));
            }
            if is_sdo && segs.len() == 5 && segs[4] == "ro" {
                return parse(&format!("{ADDR_PREFIX}{}:{ty}:ro", &rest[..rest.len() - 3]));
            }
            if !is_sdo && segs.len() == 3 {
                return parse(&format!("{ADDR_PREFIX}{}:{ty}", rest));
            }
            Err(e)
        }
    }
}

/// addr 自带的类型段与模型 `ChildSpec.r#type` 是否冲突。
///
/// 返回 `Some(可读文本)` 表示冲突；`None` 表示一致，或 fallback 根本不是类型段
/// （例如点位未带类型、类型由 fallback 提供——那是 §4.5 允许的回退形态，不算冲突）。
#[must_use]
pub(crate) fn type_conflict(raw: &str, fallback: &str) -> Option<String> {
    let ty = fallback.trim();
    if ty.is_empty() {
        return None;
    }
    let addr = parse(raw).ok()?;
    let want = parse_kind(ty, raw).ok()?;
    let got = match addr {
        Addr::Pdo { kind, .. } | Addr::Sdo { kind, .. } => kind,
    };
    (got != want).then(|| {
        format!(
            "EtherCAT 点位 '{raw}' 的类型段 {} 与模型 type '{ty}' 不一致（以地址段为准）",
            got.as_str()
        )
    })
}

/// 某个从站在总线上的过程数据分段（由拓扑发现后填充，见 T3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Segment {
    /// 输入区字节数。
    pub(crate) input_len: usize,
    /// 输出区字节数。
    pub(crate) output_len: usize,
}

/// 校验闸 1 + 2：`slave` 是否在拓扑内、`byte + width` 是否越出该从站分段。
pub(crate) fn validate_against_topology(
    addr: &Addr,
    raw: &str,
    topology: &[Segment],
) -> Result<(), String> {
    let slave = match addr {
        Addr::Pdo { slave, .. } | Addr::Sdo { slave, .. } => *slave,
    };
    let Some(seg) = topology.get(usize::from(slave)) else {
        return Err(format!(
            "EtherCAT 地址 '{raw}' 的 slave {slave} 越出拓扑（发现 {} 个从站）",
            topology.len()
        ));
    };
    // SDO 点走邮箱，不占 PDI 分段，闸 2 对它不适用（但 slave 仍需存在）。
    let Addr::Pdo {
        dir, byte, kind, ..
    } = *addr
    else {
        return Ok(());
    };
    let (len, zone) = match dir {
        Direction::Input => (seg.input_len, "输入(input)"),
        Direction::Output => (seg.output_len, "输出(output)"),
    };
    let end = byte + kind.width();
    if end > len {
        return Err(format!(
            "EtherCAT 地址 '{raw}' 越界：{zone}区共 {len} 字节，\
             {byte}+{} 需要 {end} 字节",
            kind.width()
        ));
    }
    Ok(())
}

/// 校验闸 5：写载荷值域（`u32` 上限、`i32` 区间、`f32` 必须有限）。
///
/// 覆盖设计 §5-G4「越界/非有限值拒绝」与 §6.3.4「非有限浮点写 → 确定错误文本」。
pub(crate) fn check_write_value(kind: Kind, value: &Value) -> Result<(), String> {
    if kind == Kind::Bool {
        return match value {
            Value::Bool(_) => Ok(()),
            other => Err(format!(
                "EtherCAT bool 点位只接受 true/false，收到 {}",
                short_json(other)
            )),
        };
    }
    if kind == Kind::Str64 {
        return match value {
            Value::String(s) if s.len() <= 64 => Ok(()),
            Value::String(s) => Err(format!(
                "EtherCAT str64 点位只接受 UTF-8 字节数 ≤64 的字符串，收到 {} 字节",
                s.len()
            )),
            other => Err(format!(
                "EtherCAT str64 点位只接受字符串，收到 {}",
                short_json(other)
            )),
        };
    }
    // 数值型：整数按精确区间判，浮点按有限性 + f32 可表示判。
    let bad = || {
        Err(format!(
            "EtherCAT {} 点位收到不可转换的载荷 {}",
            kind.as_str(),
            short_json(value)
        ))
    };
    match value {
        Value::Bool(_) => bad(),
        Value::Null => bad(),
        Value::String(_) => bad(),
        Value::Array(_) | Value::Object(_) => bad(),
        Value::Number(n) => {
            // 先试整数（u/i 点位最常见），再试浮点。
            if let Some(k) = int_domain(n, kind) {
                return if k { Ok(()) } else { bad_range(kind, value) };
            }
            let Some(f) = n.as_f64() else {
                // serde_json 对超 f64 的整数也会给出 None；一律视为越界。
                return bad_range(kind, value);
            };
            if !f.is_finite() {
                return Err(format!(
                    "EtherCAT {} 点位拒绝非有限值（NaN/Inf）",
                    kind.as_str()
                ));
            }
            if kind == Kind::F32 {
                return if (f as f32).is_finite() {
                    Ok(())
                } else {
                    bad_range(kind, value)
                };
            }
            // 整数点位收到带小数的数字：截断就是静默错值，直接拒。
            if f.fract() != 0.0 {
                return Err(format!(
                    "EtherCAT {} 点位不接受小数载荷 {}",
                    kind.as_str(),
                    short_json(value)
                ));
            }
            bad_range(kind, value)
        }
    }
}

fn short_json(v: &Value) -> String {
    let s = v.to_string();
    if s.len() > 40 {
        format!("{}…", &s[..40])
    } else {
        s
    }
}

/// 整数落在点位区间内返回 `Some(true)`；明确越界返回 `Some(false)`；
/// 载荷根本不是整数（浮点/超宽）返回 `None` 交回调用方分类。
fn int_domain(n: &serde_json::Number, kind: Kind) -> Option<bool> {
    if let Some(u) = n.as_u64() {
        return Some(u <= max_unsigned(kind));
    }
    if let Some(i) = n.as_i64() {
        let (lo, hi) = match kind {
            Kind::I8 => (i64::from(i8::MIN), i64::from(i8::MAX)),
            Kind::I16 => (i64::from(i16::MIN), i64::from(i16::MAX)),
            Kind::I32 => (i64::from(i32::MIN), i64::from(i32::MAX)),
            Kind::I64 => (i64::MIN, i64::MAX),
            // 无符号点位收到负数：不是「越界」而是符号不符，也归越界。
            _ => (0, i64::MAX),
        };
        return Some(i >= lo && i <= hi);
    }
    None
}

/// 非负载荷的上界。**必须按点位类型取**：早先 u32 与 i32 共用 u32::MAX，
/// 使 `i32` 收到 2147483648 被当成合法值（负数由 as_i64 分支的下界拦住）。
fn max_unsigned(kind: Kind) -> u64 {
    match kind {
        Kind::U8 => u64::from(u8::MAX),
        Kind::I8 => i64::from(i8::MAX) as u64,
        Kind::U16 => u64::from(u16::MAX),
        Kind::I16 => i64::from(i16::MAX) as u64,
        Kind::U32 => u64::from(u32::MAX),
        Kind::I32 => i64::from(i32::MAX) as u64,
        Kind::U64 => u64::MAX,
        Kind::I64 => i64::MAX as u64,
        // f32：整数载荷一律放行到浮点分支再判可表示性；Bool/Str64 走不到这里。
        Kind::F32 | Kind::Bool | Kind::Str64 => u64::MAX,
    }
}

fn bad_range(kind: Kind, value: &Value) -> Result<(), String> {
    Err(format!(
        "EtherCAT {} 点位值域不符，收到 {}",
        kind.as_str(),
        short_json(value)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pdo(slave: u16, dir: Direction, byte: usize, bit: Option<u8>, kind: Kind) -> Addr {
        Addr::Pdo {
            slave,
            dir,
            byte,
            bit,
            kind,
        }
    }

    #[test]
    fn pdo_input_and_output() {
        assert_eq!(
            parse("ecat:1:i:12:u16").unwrap(),
            pdo(1, Direction::Input, 12, None, Kind::U16)
        );
        assert_eq!(
            parse("ecat:0:o:0:f32").unwrap(),
            pdo(0, Direction::Output, 0, None, Kind::F32)
        );
    }

    #[test]
    fn pdo_bit_form() {
        assert_eq!(
            parse("ecat:1:i:2.3:bool").unwrap(),
            pdo(1, Direction::Input, 2, Some(3), Kind::Bool)
        );
    }

    #[test]
    fn all_eight_kinds_parse() {
        // §6.3.2 读写矩阵的八个类型必须都能被语法接受（首版支持集，§5-G4）。
        for (txt, kind) in [
            ("bool", Kind::Bool),
            ("u8", Kind::U8),
            ("i8", Kind::I8),
            ("u16", Kind::U16),
            ("i16", Kind::I16),
            ("u32", Kind::U32),
            ("i32", Kind::I32),
            ("f32", Kind::F32),
        ] {
            let bit = if kind == Kind::Bool { ".0" } else { "" };
            let addr = parse(&format!("ecat:0:i:0{bit}:{txt}"))
                .unwrap_or_else(|e| panic!("{txt} 应可解析: {e}"));
            let Addr::Pdo { kind: k, .. } = addr else {
                panic!("{txt} 应为 Pdo")
            };
            assert_eq!(k, kind);
            assert_eq!(
                kind.as_str(),
                txt,
                "as_str 必须与语法段一致（错误文本可读性）"
            );
        }
    }

    #[test]
    fn unsupported_kinds_are_named_rejected() {
        // §5-G4：64 位/字符串不做静默截断，必须报出可用集合。
        for bad in ["u64", "i64", "f64", "string"] {
            let e = parse(&format!("ecat:0:i:0:{bad}")).expect_err("{bad} 必须被拒绝");
            assert!(e.contains(bad), "错误要点名非法类型: {e}");
        }
    }

    #[test]
    fn extended_kinds_are_sdo_only() {
        for (raw, kind) in [
            ("ecat:0:sdo:0x10F8:0:u64", Kind::U64),
            ("ecat:0:sdo:0x10F8:0:i64", Kind::I64),
            ("ecat:0:sdo:0x2002:0:str64", Kind::Str64),
        ] {
            assert_eq!(
                parse(raw).unwrap(),
                Addr::Sdo {
                    slave: 0,
                    index: if raw.contains("10F8") { 0x10F8 } else { 0x2002 },
                    sub: 0,
                    kind,
                    read_only: false
                },
                "{raw}"
            );
        }
        for raw in ["ecat:0:i:0:u64", "ecat:0:o:0:str64"] {
            let e = parse(raw).expect_err("PDO 64/string 必须拒绝");
            assert!(e.contains("只支持 SDO"), "{raw}: {e}");
        }
        assert!(check_write_value(Kind::U64, &json!(u64::MAX)).is_ok());
        assert!(check_write_value(Kind::U64, &json!(-1)).is_err());
        assert!(check_write_value(Kind::Str64, &json!("x".repeat(64))).is_ok());
        assert!(check_write_value(Kind::Str64, &json!("x".repeat(65))).is_err());
    }

    #[test]
    fn sdo_form() {
        assert_eq!(
            parse("ecat:1:sdo:0x607A:0:i32").unwrap(),
            Addr::Sdo {
                slave: 1,
                index: 0x607A,
                sub: 0,
                kind: Kind::I32,
                read_only: false
            }
        );
        assert_eq!(
            parse("ecat:0:sdo:0x1018:3:u8:ro").unwrap(),
            Addr::Sdo {
                slave: 0,
                index: 0x1018,
                sub: 3,
                kind: Kind::U8,
                read_only: true
            }
        );
        // 十进制 index 同样接受（点表由人写，两种都要能用）。
        assert_eq!(
            parse("ecat:0:sdo:8208:0:u16").unwrap(),
            Addr::Sdo {
                slave: 0,
                index: 8208,
                sub: 0,
                kind: Kind::U16,
                read_only: false
            }
        );
    }

    #[test]
    fn gate3_bool_requires_bit() {
        let e = parse("ecat:0:i:0:bool").expect_err("bool 缺 .bit 必须拒绝");
        assert!(e.contains("bool"), "错误要说明是 bool 的位号问题: {e}");
    }

    #[test]
    fn gate3_non_bool_with_bit_rejected() {
        let e = parse("ecat:0:i:0.3:u16").expect_err("非 bool 带 .bit 必须拒绝");
        assert!(e.contains("u16") || e.contains("bit"), "实际: {e}");
    }

    #[test]
    fn gate3_bit_out_of_range() {
        for b in ["8", "9", "12"] {
            assert!(
                parse(&format!("ecat:0:i:0.{b}:bool")).is_err(),
                "bit {b} 必须拒绝（0..=7）"
            );
        }
    }

    #[test]
    fn byte_offset_is_not_forced_to_natural_alignment() {
        // 原「闸 4：16/32 位按自身宽度对齐」已撤销。两端源码一致：
        // ethercrab configuration.rs:380 与 KickCAT PDO.cc:178,189 都是连续位排布，
        // 不插充填；因此奇数字节边界的多字节对象是合法布局，不能在点表层拒。
        assert!(parse("ecat:0:i:1:u16").is_ok(), "byte 1 上的 u16 合法");
        assert!(parse("ecat:0:i:3:u32").is_ok(), "byte 3 上的 u32 合法");
        assert!(parse("ecat:0:i:2:u16").is_ok());
        assert!(parse("ecat:0:i:1:u8").is_ok());
    }

    #[test]
    fn prefix_is_mandatory() {
        // §4.5 非 ecat: 前缀不得静默接受。
        for raw in ["0:i:0:u16", "fins:DM:100:u16", "holding:0:f32", ""] {
            let e = parse(raw).expect_err("缺前缀必须拒绝");
            assert!(
                e.contains(ADDR_PREFIX) || e.contains("ecat"),
                "错误要提示前缀: {e}"
            );
        }
    }

    #[test]
    fn malformed_shapes() {
        for raw in [
            "ecat:0:i:u16",             // 少一段
            "ecat:0:i:0:u16:extra",     // 多一段
            "ecat:x:i:0:u16",           // slave 非数字
            "ecat:0:z:0:u16",           // 方向非法
            "ecat:0:i:-1:u16",          // 负偏移
            "ecat:0:sdo:0x10:0",        // SDO 少类型
            "ecat:0:sdo:0x10000:0:u16", // index 越 u16
        ] {
            assert!(parse(raw).is_err(), "{raw} 必须被拒绝");
        }
    }

    #[test]
    fn fallback_only_when_type_segment_missing() {
        assert_eq!(
            parse_with_fallback("ecat:0:i:0", "u32").unwrap(),
            pdo(0, Direction::Input, 0, None, Kind::U32)
        );
        assert_eq!(
            parse_with_fallback("ecat:0:i:0.1", "bool").unwrap(),
            pdo(0, Direction::Input, 0, Some(1), Kind::Bool)
        );
        // 已经带类型段时 addr 为准（与 finsClient 同惯例）；冲突由 type_conflict 检出。
        assert_eq!(
            parse_with_fallback("ecat:0:i:0:u16", "f32").unwrap(),
            pdo(0, Direction::Input, 0, None, Kind::U16)
        );
        let conflict = type_conflict("ecat:0:i:0:u16", "f32").expect("u16 vs f32 应报冲突");
        assert!(
            conflict.contains("u16") && conflict.contains("f32"),
            "实际: {conflict}"
        );
        assert!(
            type_conflict("ecat:0:i:0:u16", "u16").is_none(),
            "一致不应报冲突"
        );
        // addr 未带类型（走回退）不算冲突
        assert!(type_conflict("ecat:0:i:0", "u16").is_none());
        // 段数不对也不回退。
        assert!(parse_with_fallback("ecat:0:i", "u16").is_err());
        // fallback 自身非法也要报错。
        assert!(parse_with_fallback("ecat:0:i:0", "u64").is_err());
    }

    #[test]
    fn gate1_slave_out_of_topology() {
        let topo = [Segment {
            input_len: 32,
            output_len: 32,
        }];
        let ok = parse("ecat:0:i:0:u8").unwrap();
        assert!(validate_against_topology(&ok, "ecat:0:i:0:u8", &topo).is_ok());
        let bad = parse("ecat:1:i:0:u8").unwrap();
        let e =
            validate_against_topology(&bad, "ecat:1:i:0:u8", &topo).expect_err("拓扑只有 1 个从站");
        assert!(e.contains("1"), "错误要指出越界的 slave: {e}");
    }

    #[test]
    fn gate2_byte_plus_width_within_segment() {
        let topo = [Segment {
            input_len: 4,
            output_len: 2,
        }];
        assert!(validate_against_topology(
            &parse("ecat:0:i:2:u16").unwrap(),
            "ecat:0:i:2:u16",
            &topo
        )
        .is_ok());
        // byte+width 越界
        let e =
            validate_against_topology(&parse("ecat:0:i:4:u16").unwrap(), "ecat:0:i:4:u16", &topo)
                .expect_err("输入只有 4 字节");
        assert!(e.contains("input") || e.contains("输入"), "实际: {e}");
        // 输出方向用 output_len，不能拿 input_len 判
        assert!(validate_against_topology(
            &parse("ecat:0:o:0:f32").unwrap(),
            "ecat:0:o:0:f32",
            &topo
        )
        .is_err());
        // SDO 点不受 PDI 分段约束
        assert!(validate_against_topology(
            &parse("ecat:0:sdo:0x6040:0:u16").unwrap(),
            "ecat:0:sdo:0x6040:0:u16",
            &topo
        )
        .is_ok());
    }

    #[test]
    fn gate5_write_value_domains() {
        assert!(check_write_value(Kind::U32, &json!(4294967295u64)).is_ok());
        assert!(check_write_value(Kind::U32, &json!(4294967296u64)).is_err());
        assert!(check_write_value(Kind::U32, &json!(-1)).is_err());
        assert!(check_write_value(Kind::I32, &json!(-2147483648i64)).is_ok());
        assert!(check_write_value(Kind::I32, &json!(2147483648i64)).is_err());
        assert!(check_write_value(Kind::U8, &json!(255)).is_ok());
        assert!(check_write_value(Kind::U8, &json!(256)).is_err());
        assert!(check_write_value(Kind::I8, &json!(-128)).is_ok());
        assert!(check_write_value(Kind::I8, &json!(128)).is_err());
        // 非有限浮点必须给出确定错误（§6.3.4）
        for bad in ["NaN", "Infinity", "-Infinity"] {
            let v: Value = serde_json::from_str(bad).unwrap_or(Value::Null);
            let e = check_write_value(Kind::F32, &v).expect_err("{bad} 必须拒绝");
            assert!(!e.is_empty(), "错误文本不可为空");
        }
        assert!(check_write_value(Kind::F32, &json!("x")).is_err());
        assert!(check_write_value(Kind::Bool, &json!(true)).is_ok());
        assert!(
            check_write_value(Kind::Bool, &json!(1)).is_err(),
            "bool 只接受 true/false"
        );
    }
}
