//! P3 T3.1：平台真实 bundle → rs-iot DeviceModel 的跨仓 golden。
//!
//! fixture 的 `bundle` 是 device-model-platform 的 `rs-iot-edge@3` 实际编译输出
//! 快照（含 provenance/comm_profiles/x_ 扩展）；`expected_models` 的值是 rs-iot
//! 持久化 `DeviceModel` 的精确序列化字符串。测试走真实 `sync::apply_bundle`
//! 写入路径，并核对 `sync/status` 摘要与幂等 skipped。

mod common;

use rs_iot::model::{store, sync};
use serde_json::Value;

#[tokio::test]
async fn platform_bundle_projection_matches_golden_and_status() {
    let dir = common::test_data_dir("sync-projection-golden");
    let (handle, client) = common::start_lux(dir.to_str().expect("utf8")).await;
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/sync_projection.json")).expect("fixture json");
    let bundle = &fixture["bundle"];

    let report = sync::apply_bundle(&client, bundle)
        .await
        .expect("platform bundle apply");
    assert_eq!(report.applied, vec!["acme-dtz341@1"]);
    assert!(report.skipped.is_empty());

    let stored = store::get_model(&client, "acme-dtz341@1")
        .await
        .unwrap()
        .expect("model stored");
    let actual = serde_json::to_string(&stored).unwrap();
    let expected = fixture["expected_models"]["acme-dtz341@1"]
        .as_str()
        .expect("expected model string");
    assert_eq!(
        actual, expected,
        "rs-iot stored model drift vs platform bundle golden"
    );

    let status = sync::status(&client).await.unwrap();
    assert_eq!(status.len(), 1);
    assert_eq!(status[0].model_id, "acme-dtz341@1");
    assert_eq!(status[0].source_id, "acme-dtz341");
    assert_eq!(status[0].source_revision, 1);
    assert_eq!(status[0].source_version, "2024 年款");
    assert_eq!(status[0].projection, "rs-iot-edge@3");
    assert_eq!(
        status[0].source_url.as_deref(),
        Some("https://platform.example/api/v1/models/acme-dtz341")
    );
    assert_eq!(
        status[0].content_hash,
        bundle["models"][0]["provenance"]["content_hash"]
            .as_str()
            .unwrap()
    );

    let again = sync::apply_bundle(&client, bundle).await.unwrap();
    assert!(again.applied.is_empty());
    assert_eq!(again.skipped, vec!["acme-dtz341@1"]);
    common::stop_lux(handle).await;
}
