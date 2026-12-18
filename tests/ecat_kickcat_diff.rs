#![cfg(feature = "ethercat")]
//! T8: differential read test against KickCAT's own C++ master.
//!
//! The same emulated slave ESI is driven twice over Lane B: once by
//! `rs-ecat-master-dump` (KickCAT Bus) and once by our `ethercatClient`.  The
//! C++ dump is the oracle; every point we read must match its bytes.  This is
//! deliberately not a one-sided "our value is non-empty" assertion: a shared
//! implementation mistake would otherwise become self-consistent.
//!
//! Output bytes are compared as well: the C++ master sets every output byte to
//! 0x55 and the plugin writes the same pattern; the relay's peer snapshot must
//! show that pattern.  A missing C++ tooling build is an explicit SKIP (with a
//! reason), never a silent pass.

mod common;

use std::collections::BTreeMap;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rs_iot::host::{BridgeRegistry, CtlRegistry, HostContext};
use rs_iot::plugin::instance::InstanceManager;
use rs_iot::plugin::traits::Processor;
use rs_iot::transform::passthrough::Passthrough;
use rs_iot::types::{
    AppType, ChildSpec, DeviceSpec, HostKind, Hwid, InstConfig, InstId, PluginName, Sample,
};
use serde_json::json;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const DEV: &str = "dev1";
const ESI_REL: &str = "tools/ecat-sim/fixtures/rsiot_test_coe.xml";

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn relay_bin() -> Option<PathBuf> {
    let cached = PathBuf::from("/tmp/rs-iot-ecat-sim/rs-ecat-relay");
    if cached.is_file() {
        return Some(cached);
    }
    let script = repo_root().join("tools/ecat-sim/build.sh");
    // 经 bash 调用：build.sh 在仓库内是 100644（无执行位，同 scripts/ 下全部 .sh
    // 的既有约定）。裸路径 exec 会 EACCES ⇒ 这里 `.ok()?` 吞掉 ⇒ 用例静默 SKIP，
    // CI 上一路「绿」却一个都没跑。
    let out = Command::new("bash")
        .arg(&script)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then_some(cached)
        .filter(|p| p.is_file())
}

fn master_bin() -> Option<PathBuf> {
    let cached = PathBuf::from("/tmp/rs-iot-ecat-sim/rs-ecat-master-dump");
    if cached.is_file() {
        return Some(cached);
    }
    let script = repo_root().join("tools/ecat-sim/build.sh");
    let out = Command::new("bash")
        .arg(&script)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then_some(cached)
        .filter(|p| p.is_file())
}

fn esi_path() -> PathBuf {
    repo_root().join(ESI_REL)
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap_or(0))
        .collect()
}

fn child(label: &str, value: &str, ty: &str) -> ChildSpec {
    ChildSpec {
        label: label.into(),
        value: value.into(),
        r#type: ty.into(),
        props: None,
    }
}

fn coe_children() -> Vec<ChildSpec> {
    vec![
        child("w_sensor", "ecat:0:i:0:u16", "u16"),
        child("w_din", "ecat:0:i:2.0:bool", "bool"),
        child("w_status", "ecat:0:i:2.7:bool", "bool"),
        child("c_cmd", "ecat:0:o:0:u16", "u16"),
        child("c_dout", "ecat:0:o:2.0:bool", "bool"),
        child("c_en", "ecat:0:o:2.7:bool", "bool"),
        child("sdev_type", "ecat:0:sdo:0x1000:0:u32", "u32"),
        child("sidentity", "ecat:0:sdo:0x1018:1:u32", "u32"),
        child("sbig", "ecat:0:sdo:0x10F8:0:u64", "u64"),
        child("sstr", "ecat:0:sdo:0x2002:0:str64", "string"),
    ]
}

struct Fixture {
    child: Child,
    dir: PathBuf,
    endpoint: PathBuf,
}

impl Fixture {
    fn spawn(name: &str, relay: &Path) -> Result<Self, String> {
        let dir = common::test_data_dir(&format!("ecat-diff-{name}"));
        std::fs::create_dir_all(&dir).map_err(|e| format!("create_dir: {e}"))?;
        let link = dir.join("esi0.xml");
        if !link.exists() {
            symlink(esi_path(), &link).map_err(|e| format!("symlink: {e}"))?;
        }
        let cfg = dir.join("slave0.json");
        std::fs::write(&cfg, "{\"esi\":\"esi0.xml\"}\n").map_err(|e| format!("cfg: {e}"))?;
        let endpoint = dir.join("relay.sock");
        let child = Command::new(relay)
            .args([
                "--endpoint",
                endpoint.to_str().unwrap(),
                "--slave",
                cfg.to_str().unwrap(),
                "--iter",
                "4294967295",
                "--dump",
                dir.join("snapshot.txt").to_str().unwrap(),
                "--dump-len",
                "64",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("spawn relay: {e}"))?;
        // Wait for the UDS socket (listen happens before accept).
        let deadline = Instant::now() + Duration::from_secs(5);
        while !endpoint.exists() {
            if Instant::now() >= deadline {
                return Err("relay socket did not appear".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(Self {
            child,
            dir,
            endpoint,
        })
    }

    fn endpoint(&self) -> &Path {
        &self.endpoint
    }

    async fn snapshot(&self) -> Option<BTreeMap<usize, (Vec<u8>, Vec<u8>)>> {
        let text = tokio::fs::read_to_string(self.dir.join("snapshot.txt"))
            .await
            .ok()?;
        let mut out = BTreeMap::new();
        for line in text.lines() {
            let mut it = line.split_whitespace();
            let (Some(i), Some(a), Some(b)) = (it.next(), it.next(), it.next()) else {
                continue;
            };
            let Ok(i) = i.parse::<usize>() else { continue };
            out.insert(i, (unhex(a), unhex(b)));
        }
        (!out.is_empty()).then_some(out)
    }

    async fn wait_snapshot(
        &self,
        timeout: Duration,
    ) -> Option<BTreeMap<usize, (Vec<u8>, Vec<u8>)>> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(s) = self.snapshot().await {
                return Some(s);
            }
            if Instant::now() >= deadline {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if std::thread::panicking() {
            eprintln!("KEEP fixture dir for triage: {}", self.dir.display());
        } else {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

#[derive(Debug)]
struct Oracle {
    input: Vec<u8>,
    output: Vec<u8>,
    sdo1000: Vec<u8>,
    sdo1018_1: Vec<u8>,
    sdo10f8: Vec<u8>,
    sdo2002: Vec<u8>,
}

fn parse_oracle(path: &Path) -> Result<Oracle, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("oracle: {e}"))?;
    let mut m = BTreeMap::new();
    for line in text.lines() {
        if let Some((k, v)) = line.split_once('=') {
            m.insert(k.to_string(), unhex(v.trim()));
        }
    }
    let get = |k: &str| {
        m.get(k)
            .cloned()
            .ok_or_else(|| format!("oracle missing {k}"))
    };
    Ok(Oracle {
        input: get("input")?,
        output: get("output")?,
        sdo1000: get("sdo1000")?,
        sdo1018_1: get("sdo1018_1")?,
        sdo10f8: get("sdo10f8")?,
        sdo2002: get("sdo2002")?,
    })
}

async fn rtdata(client: &lux::EmbeddedClient, tag: &str) -> Option<String> {
    common::rtdata_value(client, DEV, tag)
        .await
        .and_then(|v| v.as_str().map(str::to_string))
}

async fn wait_rtdata(
    client: &lux::EmbeddedClient,
    tag: &str,
    want: &str,
    timeout: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if rtdata(client, tag).await.as_deref() == Some(want) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ecat_plugin_reads_the_same_bytes_as_kickcat_master() {
    let Some(relay) = relay_bin() else {
        common::skip_or_fail("EtherCAT relay binary unavailable");
        return;
    };
    let Some(master) = master_bin() else {
        common::skip_or_fail("EtherCAT C++ master dump unavailable");
        return;
    };

    // Phase 1: KickCAT master oracle.
    let oracle = {
        let fixture = match Fixture::spawn("oracle", &relay) {
            Ok(f) => f,
            Err(e) => {
                common::skip_or_fail(e);
                return;
            }
        };
        let oracle_path = fixture.dir.join("master.txt");
        // 有界等待而不是 `Command::status()`：这是 async 测试，同步阻塞在这里
        // 会把 tokio worker 整条占死——对端工装一旦不回帧，表现就是「测试挂住」
        // 而不是「测试红」（本机实测出现过一次 5 分钟无输出，复现不了，但根因
        // 就是这个无界阻塞）。超时后杀进程并明确报错。
        let mut child = Command::new(&master)
            .args([
                "--endpoint",
                fixture.endpoint().to_str().unwrap(),
                "--out",
                oracle_path.to_str().unwrap(),
            ])
            .spawn()
            .expect("spawn C++ master");
        let deadline = Instant::now() + Duration::from_secs(60);
        let status = loop {
            match child.try_wait() {
                Ok(Some(st)) => break st,
                Ok(None) => {}
                Err(e) => panic!("查询 C++ 主站状态失败: {e}"),
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("C++ 主站 60s 内未退出（工装或 relay 没响应）");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        assert!(status.success(), "C++ master dump failed: {status}");
        let parsed = parse_oracle(&oracle_path).expect("parse oracle");
        drop(fixture);
        parsed
    };

    // Phase 2: our plugin against a fresh instance of the same slave.
    let fixture = match Fixture::spawn("plugin", &relay) {
        Ok(f) => f,
        Err(e) => {
            common::skip_or_fail(e);
            return;
        }
    };
    let data_dir = common::test_data_dir("ecat-diff-plugin-db");
    let (handle, client) = common::start_lux(data_dir.to_str().unwrap()).await;
    rs_iot::db::identity::bootstrap(&client)
        .await
        .expect("bootstrap");
    let bindings = common::register_devices_as_models(
        &client,
        "ecatdiff",
        "ethercatClient",
        vec![DeviceSpec {
            label: "ECAT".into(),
            value: DEV.into(),
            children: coe_children(),
            slave_id: None,
        }],
    )
    .await;

    let metrics = Arc::new(rs_iot::process_metrics::ProcessMetrics::new());
    let ctx = HostContext {
        rtdata_lux: client.clone(),
        lux: client.clone(),
        hwid: Hwid::new("it-hwid"),
        shutdown: CancellationToken::new(),
        ctl_registry: CtlRegistry::new(metrics.clone()),
        bridge_registry: BridgeRegistry::new(),
        metrics,
        trace_registry: rs_iot::io_trace::TraceRegistry::new(),
        event_tx: rs_iot::event_bus::EventBus::dummy(),
        history: None,
    };
    let (hub_tx, hub_rx) = mpsc::channel::<Sample>(64);
    let mgr = Arc::new(InstanceManager::new(ctx.clone(), hub_tx));
    let pt = ctx.shutdown.child_token();
    let _pipeline = tokio::spawn(rs_iot::pipeline::run(
        ctx.clone(),
        hub_rx,
        Arc::new(Passthrough) as Arc<dyn Processor>,
        1,
        pt,
    ));
    let inst = InstConfig {
        inst_id: InstId::new("ecatdiff"),
        inst_name: "diff".into(),
        app_code: PluginName::new("ethercatClient"),
        app_type: AppType::South,
        auto_start: true,
        app_config: json!({
            "transport": "relay",
            "relay_endpoint": fixture.endpoint().to_string_lossy(),
            "cycle_ms": 4,
            "publish_ms": 50,
            "io_timeout_ms": 2000,
            "sdo_timeout_ms": 1000,
            "sdo_poll_ms": 200
        }),
        devices: bindings,
        host_kind: HostKind::Builtin,
    };
    mgr.start_source(inst).await.expect("start ethercatClient");

    // PDO input: derive each point from the oracle's raw bytes.
    let want_u16 = u16::from_le_bytes([oracle.input[0], oracle.input[1]]).to_string();
    let bit0 = oracle.input[2] & 1 == 1;
    let bit7 = (oracle.input[2] >> 7) & 1 == 1;
    assert!(
        wait_rtdata(&client, "w_sensor", &want_u16, Duration::from_secs(20)).await,
        "PDO u16 mismatch: oracle {:02x?}, got {:?}",
        oracle.input,
        rtdata(&client, "w_sensor").await
    );
    assert!(
        wait_rtdata(
            &client,
            "w_din",
            if bit0 { "true" } else { "false" },
            Duration::from_secs(10)
        )
        .await
    );
    assert!(
        wait_rtdata(
            &client,
            "w_status",
            if bit7 { "true" } else { "false" },
            Duration::from_secs(10)
        )
        .await
    );

    // SDOs: exact byte-for-byte values.
    let s1000 = u32::from_le_bytes(oracle.sdo1000[..4].try_into().unwrap()).to_string();
    let s1018 = u32::from_le_bytes(oracle.sdo1018_1[..4].try_into().unwrap()).to_string();
    let s10f8 = u64::from_le_bytes(oracle.sdo10f8[..8].try_into().unwrap()).to_string();
    let s2002 = {
        let end = oracle
            .sdo2002
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(oracle.sdo2002.len());
        String::from_utf8_lossy(&oracle.sdo2002[..end]).into_owned()
    };
    assert!(
        wait_rtdata(&client, "sdev_type", &s1000, Duration::from_secs(20)).await,
        "SDO 0x1000 mismatch: oracle {s1000}, got {:?}",
        rtdata(&client, "sdev_type").await
    );
    assert!(
        wait_rtdata(&client, "sidentity", &s1018, Duration::from_secs(20)).await,
        "SDO 0x1018:1 mismatch: oracle {s1018}, got {:?}",
        rtdata(&client, "sidentity").await
    );
    assert!(
        wait_rtdata(&client, "sbig", &s10f8, Duration::from_secs(20)).await,
        "SDO 0x10F8 mismatch: oracle {s10f8}, got {:?}",
        rtdata(&client, "sbig").await
    );
    assert!(
        wait_rtdata(&client, "sstr", &s2002, Duration::from_secs(20)).await,
        "SDO 0x2002 mismatch: oracle {s2002:?}, got {:?}",
        rtdata(&client, "sstr").await
    );

    // Output: the C++ master set every output byte to 0x55. Do the same via the
    // plugin's write contract, then read the peer's actual output snapshot.
    // 用 iter().enumerate() 而非 0..len() 索引：clippy 1.100 的 needless_range_loop
    // 在 `-D warnings` 下即红（CI 的 stable 比本机新一个 minor，本机 1.99 无此 lint）。
    for (byte, want) in oracle.output.iter().enumerate() {
        let req_id = format!("ecat-diff-{byte}-{}", std::process::id());
        let rx = mgr.begin_write_ack(&req_id);
        assert!(mgr.send_ctl(
            "ecatdiff",
            rs_iot::types::CtlMessage {
                instance: InstId::new("ecatdiff"),
                devid: DEV.into(),
                cmd: "write".into(),
                data: json!({"address": format!("ecat:0:o:{byte}:u8"), "value": want}).to_string(),
                request_id: Some(req_id),
            }
        ));
        tokio::time::timeout(Duration::from_secs(5), rx)
            .await
            .expect("write ack timeout")
            .expect("ack slot")
            .expect("PDO write should be acked");
    }
    let snap = fixture
        .wait_snapshot(Duration::from_secs(15))
        .await
        .expect("peer snapshot");
    assert_eq!(
        snap[&0].1[..oracle.output.len()],
        oracle.output[..],
        "peer output mismatch: oracle {:02x?}, got {:02x?}",
        oracle.output,
        snap[&0].1
    );

    ctx.shutdown.cancel();
    mgr.stop_all().await;
    drop(fixture);
    common::stop_lux(handle).await;
}
