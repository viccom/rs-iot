//! 绑定展开（M-2 装配期）：`DeviceBinding` → 设备模型点表 → 已解析绝对地址 →
//! 合成旧形态 [`DeviceSpec`] 供插件装配（计划 §一.2：resolve 一次性完成，
//! 插件后续逻辑看到的都是绝对地址串，地址解析器零改动）。
//!
//! 数据流：devreg 查设备（→ params/overrides）→ devmodels 查模板（→ tags）→
//! `addr::resolve(模板 addr, 设备 params)` → `DeviceSpec{value: devid,
//! children: [{label: tag 名, value: 绝对地址或 tag 名（纯软）, type: data_type}]}`。
//!
//! 绑定展开失败（设备不在 devreg / 模型悬空 / 参数缺）→ [`RsIotError::Model`]，
//! `startinst` 据此 4xx 拒启动（实例配置是绑定意图，展开是事实校验）。

use crate::error::RsIotError;
use crate::model::addr;
use crate::model::store;
use crate::model::types::{DeviceEntry, DeviceModel, TagRw};
use crate::types::{ChildSpec, DeviceBinding, DeviceSpec};
use lux::EmbeddedClient;
use std::collections::{BTreeMap, HashMap};

/// 展开产物（含设备实体与模型引用，供 props/覆盖消费方使用）。
#[derive(Debug, Clone)]
pub struct ExpandedDevice {
    /// 设备 id（= rtdata key）。
    pub devid: String,
    /// 协议绑定参数原样。
    pub bind: BTreeMap<String, String>,
    /// devreg 条目（params/overrides）。
    pub entry: DeviceEntry,
    /// 设备模型（tags 模板）。
    pub model: DeviceModel,
}

impl ExpandedDevice {
    /// 合成插件装配视图（旧 DeviceSpec 形态）：label = tag 名（= 采集 tag key），
    /// value = 已解析绝对地址（纯软模型 addr=None 时 = tag 名），type = data_type，
    /// slave_id ← bind。**不含 props**（props 权威在 effective，不再走内联声明）。
    pub fn to_device_spec(&self) -> DeviceSpec {
        let children = self
            .model
            .tags
            .iter()
            .map(|t| ChildSpec {
                label: t.name.clone(),
                value: match &t.addr {
                    Some(a) => addr::resolve(a, &self.entry.params).unwrap_or_else(|e| {
                        // 装配期已校验过（expand_bindings 拒绝坏地址），防御保留原样
                        tracing::warn!("[model] tag {} 地址解析失败（保留模板原样）: {e}", t.name);
                        a.clone()
                    }),
                    None => t.name.clone(),
                },
                r#type: t.data_type.clone(),
                props: None,
            })
            .collect();
        DeviceSpec {
            label: self.devid.clone(),
            value: self.devid.clone(),
            children,
            slave_id: self.bind.get("slave_id").and_then(|s| s.parse().ok()),
        }
    }
}

/// 展开单条绑定（devreg + devmodels 各查一次；装配期调用，非热路径）。
pub async fn expand_binding(
    c: &EmbeddedClient,
    b: &DeviceBinding,
) -> Result<ExpandedDevice, RsIotError> {
    let entry = store::get_device(c, &b.devid).await?.ok_or_else(|| {
        RsIotError::Model(crate::model::validate::ModelError::ModelNotFound {
            devid: b.devid.clone(),
            model: "(devreg)".into(),
        })
    })?;
    let model = store::get_model(c, &entry.model).await?.ok_or_else(|| {
        RsIotError::Model(crate::model::validate::ModelError::ModelNotFound {
            devid: b.devid.clone(),
            model: entry.model.clone(),
        })
    })?;
    // 装配期全量校验：params 齐套 + 地址可解析（坏配置拒启动，不带病运行）。
    crate::model::validate::validate_device_entry(&entry, &model)?;
    // F-6（2026-11-01 协议语义审查）：bind.slave_id 旧实现 `parse().ok()` 静默
    // 回退实例默认值——`{"slave_id":"300"}` 会退化成 1 号从站，读写打到错设备。
    // 配置错误必须在装配期暴露：非整数直接拒；合法区间按 Modbus 单播地址
    // 1-247（0 是广播，读必超时；248-255 保留）。
    if let Some(raw) = b.bind.get("slave_id") {
        let raw = raw.trim();
        if !raw.is_empty() {
            let n: u8 = raw.parse().map_err(|_| {
                RsIotError::Config(format!(
                    "设备 {} 的 bind.slave_id={raw:?} 不是 0-255 的整数",
                    b.devid
                ))
            })?;
            if !(1..=247).contains(&n) {
                return Err(RsIotError::Config(format!(
                    "设备 {} 的 bind.slave_id={n} 超出 Modbus 从站地址 1-247（0=广播、248-255 保留）",
                    b.devid
                )));
            }
        }
    }
    for t in &model.tags {
        if let Some(a) = &t.addr {
            addr::resolve(a, &entry.params).map_err(|e| {
                RsIotError::Config(format!(
                    "设备 {} 的 tag {} 地址解析失败: {e}",
                    b.devid, t.name
                ))
            })?;
        }
    }
    Ok(ExpandedDevice {
        devid: b.devid.clone(),
        bind: b.bind.clone(),
        entry,
        model,
    })
}

/// 展开实例全部绑定 → 合成旧形态设备规格列表（插件装配入口）。
///
/// 绑定为空 → 空列表（luaClient/dataSim 允许空——M-2 dataSim 也要求预建设备，
/// 空绑定返回空 = 插件自然退出，语义同旧空 devices）。
pub async fn expand_to_specs(
    c: &EmbeddedClient,
    bindings: &[DeviceBinding],
) -> Result<Vec<DeviceSpec>, RsIotError> {
    let mut out = Vec::with_capacity(bindings.len());
    for ex in expand_devices(c, bindings).await? {
        out.push(ex.to_device_spec());
    }
    Ok(out)
}

/// 展开实例全部绑定 → 完整展开产物列表（M-3 模型快照/校验闸的数据源；
/// 含 devreg 条目与设备模型，供 effective props/标签查询）。
pub async fn expand_devices(
    c: &EmbeddedClient,
    bindings: &[DeviceBinding],
) -> Result<Vec<ExpandedDevice>, RsIotError> {
    let mut out = Vec::with_capacity(bindings.len());
    for b in bindings {
        out.push(expand_binding(c, b).await?);
    }
    Ok(out)
}

/// 写权限表（T2.4）：devid → (tag 名 → TagRw)。
///
/// 由展开产物构建，供插件写索引在装配期消费——不改 `DeviceSpec`/`ChildSpec`
/// 线格式（sidecar v2 与既有测试零扰动）。未登记的 tag 按兼容策略放行
/// （旧配置/测试构造的合成点表没有模型条目）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WriteAcl {
    by_dev: HashMap<String, HashMap<String, TagRw>>,
}

impl WriteAcl {
    /// 从展开产物构建权限表（tag 名 → rw）。
    #[must_use]
    pub fn from_expanded(expanded: &[ExpandedDevice]) -> Self {
        let mut by_dev = HashMap::with_capacity(expanded.len());
        for ex in expanded {
            let tags = ex
                .model
                .tags
                .iter()
                .map(|t| (t.name.clone(), t.rw))
                .collect();
            by_dev.insert(ex.devid.clone(), tags);
        }
        Self { by_dev }
    }

    /// 显式登记一条（测试/工具用；生产走 [`Self::from_expanded`]）。
    pub fn insert(&mut self, devid: &str, tag: &str, rw: TagRw) {
        self.by_dev
            .entry(devid.to_string())
            .or_default()
            .insert(tag.to_string(), rw);
    }

    /// 取某设备某 tag 的 rw；未登记返回 `None`。
    #[must_use]
    pub fn get(&self, devid: &str, tag: &str) -> Option<TagRw> {
        self.by_dev.get(devid).and_then(|m| m.get(tag)).copied()
    }

    /// 写门禁：显式 `rw=r` 拒绝；`rw=rw` 或未登记放行。
    pub fn check(&self, devid: &str, tag: &str) -> Result<(), String> {
        match self.get(devid, tag) {
            Some(TagRw::R) => Err(format!(
                "写命令 tag '{tag}' 在设备 {devid} 为只读（rw=r），拒绝写入"
            )),
            _ => Ok(()),
        }
    }
}

/// 展开绑定并同时构建写权限表（T2.4）——与 [`expand_to_specs`] 同一次查询，
/// 不增加设备/模型读取。
pub async fn expand_with_acl(
    c: &EmbeddedClient,
    bindings: &[DeviceBinding],
) -> Result<(Vec<DeviceSpec>, WriteAcl), RsIotError> {
    let expanded = expand_devices(c, bindings).await?;
    let acl = WriteAcl::from_expanded(&expanded);
    let specs = expanded
        .iter()
        .map(ExpandedDevice::to_device_spec)
        .collect();
    Ok((specs, acl))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::store;
    use crate::model::types::{DeviceEntry, TagOverride, TagTemplate};
    use crate::types::TagProps;

    async fn test_client(tag: &str) -> lux::EmbeddedClient {
        let cfg = crate::config::AppConfig {
            lux: crate::config::LuxConfig {
                port: 0,
                data_dir: std::env::temp_dir()
                    .join(format!("m2expand-{tag}-{}", std::process::id()))
                    .to_str()
                    .unwrap()
                    .to_string(),
                ..Default::default()
            },
            ..Default::default()
        };
        let handle = lux::run_with_config(crate::db::build_lux_config(&cfg))
            .await
            .expect("lux");
        // lux ≥0.37.1：ServerHandle drop 即发起优雅停机——测试 helper 只回
        // client，绑定保活至函数尾（进程退出统一回收）。
        let client = handle.client();
        std::mem::forget(handle); // lux ≥0.37.1：drop=停机——async helper 栈帧随 future 完成销毁，绑定保活无效，须 forget
        client
    }

    /// 模型：参数化 modbus 地址 + 纯软 tag（addr=None）。
    fn model() -> crate::model::types::DeviceModel {
        crate::model::types::DeviceModel {
            model_id: "mx".into(),
            params: vec!["base".into()],
            tags: vec![
                TagTemplate {
                    name: "va".into(),
                    data_type: "f32".into(),
                    addr: Some("holding:{base}:f32".into()),
                    props: TagProps {
                        history: true,
                        deadband: Some(0.5),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                TagTemplate {
                    name: "vb".into(),
                    data_type: "f32".into(),
                    addr: Some("holding:{base}+24:f32".into()),
                    ..Default::default()
                },
                TagTemplate {
                    name: "soft".into(),
                    data_type: "float".into(),
                    addr: None, // 纯软（dataSim 类）
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    async fn seed(c: &lux::EmbeddedClient) {
        store::set_model(c, &model()).await.unwrap();
        store::set_device(
            c,
            &DeviceEntry {
                devid: "ex1".into(),
                model: "mx".into(),
                params: [("base".to_string(), "100".to_string())].into(),
                overrides: [(
                    "vb".to_string(),
                    TagOverride {
                        deadband: Some(Some(9.0)),
                        ..Default::default()
                    },
                )]
                .into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn expand_resolves_parametrized_addresses() {
        let c = test_client("resolve").await;
        seed(&c).await;
        let specs = expand_to_specs(
            &c,
            &[DeviceBinding {
                devid: "ex1".into(),
                bind: [("slave_id".to_string(), "7".to_string())].into(),
            }],
        )
        .await
        .unwrap();
        assert_eq!(specs.len(), 1);
        let dev = &specs[0];
        assert_eq!(dev.value, "ex1");
        assert_eq!(dev.slave_id, Some(7), "slave_id 从 bind 迁入");
        // label=tag 名，value=已解析地址；纯软 tag value=tag 名。
        let va = &dev.children[0];
        assert_eq!(
            (va.label.as_str(), va.value.as_str()),
            ("va", "holding:100:f32")
        );
        let vb = &dev.children[1];
        assert_eq!(vb.value, "holding:124:f32", "+24 偏移在装配期完成");
        let soft = &dev.children[2];
        assert_eq!((soft.label.as_str(), soft.value.as_str()), ("soft", "soft"));
        assert!(
            dev.children.iter().all(|ch| ch.props.is_none()),
            "props 不走内联"
        );
    }

    #[tokio::test]
    async fn expand_missing_device_rejected() {
        let c = test_client("missing").await;
        let err = expand_to_specs(
            &c,
            &[DeviceBinding {
                devid: "ghost".into(),
                bind: BTreeMap::new(),
            }],
        )
        .await
        .unwrap_err();
        assert!(
            matches!(err, RsIotError::Model(_)),
            "设备不在 devreg 拒绝: {err:?}"
        );
    }

    #[tokio::test]
    async fn expand_missing_param_rejected() {
        let c = test_client("noaddr").await;
        store::set_model(&c, &model()).await.unwrap();
        // 直接 HSET 种缺参设备（写入校验会拦 set_device——此处模拟脏数据防御路径）。
        c.execute(
            "HSET",
            &[
                "devreg",
                "ex2",
                r#"{"devid":"ex2","model":"mx","params":{}}"#,
            ],
        )
        .await
        .unwrap();
        assert!(
            expand_to_specs(
                &c,
                &[DeviceBinding {
                    devid: "ex2".into(),
                    bind: BTreeMap::new()
                }]
            )
            .await
            .is_err(),
            "params 不齐拒绝展开"
        );
    }

    #[tokio::test]
    async fn empty_bindings_expand_to_empty() {
        let c = test_client("empty").await;
        assert!(expand_to_specs(&c, &[]).await.unwrap().is_empty());
    }

    /// F-6 回归锁：bind.slave_id 非法时**装配期拒启动**，不得静默回退实例默认值
    /// （旧实现 `parse().ok()` → None → 读写打到 1 号从站）。
    #[tokio::test]
    async fn expand_rejects_bad_slave_id() {
        let c = test_client("badslave").await;
        seed(&c).await;
        for bad in ["300", "abc", "-1", "0", "248", "255"] {
            let err = expand_to_specs(
                &c,
                &[DeviceBinding {
                    devid: "ex1".into(),
                    bind: [("slave_id".to_string(), bad.to_string())].into(),
                }],
            )
            .await
            .unwrap_err();
            assert!(
                matches!(err, RsIotError::Config(_)),
                "slave_id={bad:?} 应配置错误拒绝，实际: {err:?}"
            );
            assert!(
                err.to_string().contains("slave_id"),
                "错误信息应点名 slave_id: {err}"
            );
        }
        // 合法边界 1 / 247 放行。
        for ok in ["1", "247"] {
            let specs = expand_to_specs(
                &c,
                &[DeviceBinding {
                    devid: "ex1".into(),
                    bind: [("slave_id".to_string(), ok.to_string())].into(),
                }],
            )
            .await
            .unwrap();
            assert_eq!(specs[0].slave_id, ok.parse::<u8>().ok());
        }
    }

    /// T2.4：WriteAcl 从展开产物取 rw；rw=r 拒绝、rw=rw/未登记放行。
    #[tokio::test]
    async fn write_acl_rejects_r_and_allows_rw_and_unknown() {
        let c = test_client("acl").await;
        let mut m = model();
        m.model_id = "macl".into();
        m.tags[0].rw = TagRw::Rw; // va 可写
        m.tags[1].rw = TagRw::R; // vb 只读
        store::set_model(&c, &m).await.unwrap();
        store::set_device(
            &c,
            &DeviceEntry {
                devid: "dacl".into(),
                model: "macl".into(),
                params: [("base".to_string(), "100".to_string())].into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let (_, acl) = expand_with_acl(
            &c,
            &[DeviceBinding {
                devid: "dacl".into(),
                bind: BTreeMap::new(),
            }],
        )
        .await
        .unwrap();
        assert_eq!(acl.get("dacl", "va"), Some(TagRw::Rw));
        assert_eq!(acl.get("dacl", "vb"), Some(TagRw::R));
        assert!(acl.check("dacl", "va").is_ok());
        let err = acl.check("dacl", "vb").unwrap_err();
        assert!(err.contains("rw=r") && err.contains("vb"), "{err}");
        assert!(
            acl.check("dacl", "not-in-model").is_ok(),
            "未登记 tag 按兼容策略放行"
        );
    }
}
