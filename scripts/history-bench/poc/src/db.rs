use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Result, bail};
use chronix::arrow::array::{
    Array, BooleanArray, Float64Array, Int64Array, StringArray, UInt64Array,
};
use chronix::arrow::compute::cast;
use chronix::arrow::datatypes::DataType;
use chronix::arrow::record_batch::RecordBatch;
use chronix::prelude::*;

use crate::util::timestamp_text_ms;

pub const MEASUREMENT: &str = "metric0000";
pub const TAG_DEVID: &str = "devid";
pub const TAG_HWID: &str = "hwid";
pub const HWID: &str = "poc";
/// The bench topology: 1000 metrics (tag names) × 100 devices, plus one extra series.
pub const MEASUREMENTS: usize = 1000;
pub const DEVICES: usize = 100;

pub fn metric_name(index: usize) -> String {
    format!("metric{index:04}")
}

pub fn device_name(index: usize) -> String {
    format!("dev{index}")
}

/// Series `index` in the rs-iot measurement=metric topology.
pub fn series_identity(index: usize) -> (String, String) {
    let base = MEASUREMENTS * DEVICES;
    if index < base {
        (metric_name(index / DEVICES), device_name(index % DEVICES))
    } else {
        ("chk".to_string(), format!("chk_dead_{}", index - base))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Agg {
    Count,
    Last,
    Min,
    Max,
    Sum,
    Avg,
}

impl Agg {
    pub fn name(self) -> &'static str {
        match self {
            Self::Count => "count",
            Self::Last => "last",
            Self::Min => "min",
            Self::Max => "max",
            Self::Sum => "sum",
            Self::Avg => "avg",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    F64(f64),
    I64(i64),
    U64(u64),
    Bool(bool),
    Str(String),
}

impl Value {
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::F64(_) => "f64",
            Self::I64(_) => "i64",
            Self::U64(_) => "u64",
            Self::Bool(_) => "bool",
            Self::Str(_) => "string",
        }
    }
}

#[derive(Debug, Clone)]
pub struct RawRow {
    pub ts_ms: i64,
    pub values: Vec<(String, Value)>,
}

#[derive(Debug, Clone)]
pub struct DownsamplePoint {
    pub bucket_ms: i64,
    pub value: Option<Value>,
}

#[derive(Debug)]
pub enum QueryError {
    BadRequest(String),
    Engine(String),
}

impl std::fmt::Display for QueryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadRequest(message) => write!(f, "bad request: {message}"),
            Self::Engine(message) => write!(f, "history engine: {message}"),
        }
    }
}

impl std::error::Error for QueryError {}

#[derive(Debug, Clone)]
pub struct PocConfig {
    pub dir: PathBuf,
    pub memory_limit_mb: usize,
    pub flush_threshold_percent: usize,
    pub shard_secs: u64,
    pub retention_secs: Option<u64>,
    pub wal_size_mb: usize,
    pub cardinality_limit: usize,
    pub flush_concurrency: usize,
    pub compaction_concurrency: usize,
    pub wal_group_commit_delay_us: u64,
    pub query_timeout_secs: u64,
    pub query_parallelism: usize,
    pub max_active_queries: usize,
    /// Optional explicit query-result cap. `None` keeps the production
    /// 10%-of-memory mapping; recovery verification scans a large WAL and
    /// needs a cap above the amount of streamed Arrow bytes.
    pub max_query_result_bytes: Option<usize>,
    pub maintenance_secs: u64,
    pub read_only: bool,
}

impl PocConfig {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            memory_limit_mb: 256,
            flush_threshold_percent: 10,
            shard_secs: 3600,
            retention_secs: None,
            wal_size_mb: 1024,
            cardinality_limit: 0,
            flush_concurrency: 4,
            compaction_concurrency: 4,
            wal_group_commit_delay_us: 0,
            query_timeout_secs: 8,
            query_parallelism: 2,
            max_active_queries: 0,
            max_query_result_bytes: None,
            maintenance_secs: 30,
            read_only: false,
        }
    }

    /// The rs-iot §8 mapping: 35/10/25/15/10 percent of the memory budget.
    pub fn chronix_config(&self) -> Result<ChronixConfig> {
        if self.memory_limit_mb < 64 {
            bail!(
                "memory_limit_mb={} is below Chronix's 64 MiB minimum",
                self.memory_limit_mb
            );
        }
        let mib = 1024 * 1024;
        let mem = self.memory_limit_mb;
        let cardinality = if self.cardinality_limit == 0 {
            1_000_000
        } else {
            self.cardinality_limit
        };
        let config = ChronixConfig::builder()
            .data_dir(&self.dir)
            .max_memtable_memory(mem * 35 / 100 * mib)
            .memtable_flush_threshold(mem * self.flush_threshold_percent / 100 * mib)
            .segment_cache_size(mem * 25 / 100 * mib)
            .per_query_memory_limit(mem * 15 / 100 * mib)
            .max_query_result_bytes(
                self.max_query_result_bytes
                    .unwrap_or(mem * 10 / 100 * mib),
            )
            .max_active_queries(self.max_active_queries)
            .max_series_cardinality(cardinality)
            .flush_concurrency(self.flush_concurrency)
            .shard_duration(Duration::from_secs(self.shard_secs))
            .retention(self.retention_secs.map(Duration::from_secs))
            .wal_fsync_policy(FsyncPolicy::PerBatch)
            .wal_max_file_size(self.wal_size_mb * mib)
            .wal_group_commit_delay(Duration::from_micros(self.wal_group_commit_delay_us))
            .compaction_concurrency(self.compaction_concurrency)
            .maintenance_interval(Duration::from_secs(self.maintenance_secs))
            .query_timeout(Duration::from_secs(self.query_timeout_secs))
            .parallelism(Parallelism::threads(self.query_parallelism))
            .ooo_shard_tolerance(2)
            .read_only(self.read_only)
            .build()?;
        Ok(config)
    }
}

pub fn open(config: &PocConfig) -> Result<Chronix> {
    std::fs::create_dir_all(&config.dir)?;
    Ok(Chronix::open(config.chronix_config()?)?)
}

pub fn series_key(metric: &str, devid: &str) -> Result<SeriesKey> {
    Ok(SeriesKey::new(
        metric,
        tags! { TAG_DEVID => devid, TAG_HWID => HWID },
    )?)
}

pub fn sql_ident(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

pub fn sql_str(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

pub fn ts_literal(ms: i64) -> Result<String> {
    Ok(format!("TIMESTAMP '{}'", timestamp_text_ms(ms)?))
}

fn time_column_named(batch: &RecordBatch, name: &str) -> Result<usize> {
    batch
        .schema()
        .index_of(name)
        .map_err(|_| anyhow::anyhow!("query result has no {name} column"))
}

fn time_values_named(batch: &RecordBatch, name: &str) -> Result<Vec<i64>> {
    let index = time_column_named(batch, name)?;
    let column = batch.column(index);
    let casted = cast(column, &DataType::Int64)?;
    let array = casted
        .as_any()
        .downcast_ref::<Int64Array>()
        .ok_or_else(|| anyhow::anyhow!("_time is not an Int64-compatible column"))?;
    Ok((0..array.len()).map(|i| array.value(i)).collect())
}

fn value_at(array: &dyn Array, row: usize) -> Result<Option<Value>> {
    if array.is_null(row) {
        return Ok(None);
    }
    let value = match array.data_type() {
        DataType::Float64 => Value::F64(
            array
                .as_any()
                .downcast_ref::<Float64Array>()
                .ok_or_else(|| anyhow::anyhow!("Float64 downcast failed"))?
                .value(row),
        ),
        DataType::Int64 => Value::I64(
            array
                .as_any()
                .downcast_ref::<Int64Array>()
                .ok_or_else(|| anyhow::anyhow!("Int64 downcast failed"))?
                .value(row),
        ),
        DataType::UInt64 => Value::U64(
            array
                .as_any()
                .downcast_ref::<UInt64Array>()
                .ok_or_else(|| anyhow::anyhow!("UInt64 downcast failed"))?
                .value(row),
        ),
        DataType::Boolean => Value::Bool(
            array
                .as_any()
                .downcast_ref::<BooleanArray>()
                .ok_or_else(|| anyhow::anyhow!("Boolean downcast failed"))?
                .value(row),
        ),
        DataType::Utf8 => Value::Str(
            array
                .as_any()
                .downcast_ref::<StringArray>()
                .ok_or_else(|| anyhow::anyhow!("Utf8 downcast failed"))?
                .value(row)
                .to_string(),
        ),
        other => bail!("unsupported Arrow type in POC decoder: {other:?}"),
    };
    Ok(Some(value))
}

fn raw_rows_from_batches(batches: &[RecordBatch]) -> Result<Vec<RawRow>> {
    let mut rows = Vec::new();
    for batch in batches {
        let times = time_values_named(batch, "_time")?;
        let field_indexes: Vec<usize> = batch
            .schema()
            .fields()
            .iter()
            .enumerate()
            .filter(|(_, field)| field.name().starts_with("v_"))
            .map(|(index, _)| index)
            .collect();
        for row in 0..batch.num_rows() {
            let mut values = Vec::new();
            for &index in &field_indexes {
                let name = batch.schema().field(index).name().clone();
                if let Some(value) = value_at(batch.column(index).as_ref(), row)? {
                    values.push((name, value));
                }
            }
            rows.push(RawRow {
                ts_ms: times[row] / 1_000_000,
                values,
            });
        }
    }
    Ok(rows)
}

pub fn raw_query_full(
    db: &Chronix,
    metric: &str,
    devid: &str,
    start_ms: i64,
    end_ms: i64,
    limit: usize,
) -> Result<Vec<RawRow>> {
    if db.schema(metric).is_none() {
        return Ok(Vec::new());
    }
    let sql = format!(
        "SELECT * FROM {} WHERE {} = {} AND {} = {} AND _time >= {} AND _time < {} ORDER BY _time ASC LIMIT {}",
        sql_ident(metric),
        TAG_DEVID,
        sql_str(devid),
        TAG_HWID,
        sql_str(HWID),
        ts_literal(start_ms)?,
        ts_literal(end_ms)?,
        limit
    );
    let batches = db.sql(&sql)?;
    raw_rows_from_batches(&batches)
}

pub fn raw_query(
    db: &Chronix,
    metric: &str,
    devid: &str,
    start_ms: i64,
    end_ms: i64,
    limit: usize,
) -> Result<Vec<(i64, Value)>> {
    Ok(raw_query_full(db, metric, devid, start_ms, end_ms, limit)?
        .into_iter()
        .filter_map(|row| {
            row.values
                .into_iter()
                .next()
                .map(|(_, value)| (row.ts_ms, value))
        })
        .collect())
}

fn interval_literal(interval_ms: i64) -> String {
    if interval_ms % 1000 == 0 {
        format!("{}s", interval_ms / 1000)
    } else {
        format!("{interval_ms}ms")
    }
}

fn downsample_columns(agg: Agg, fields: &[(String, ColumnType)]) -> Option<Vec<String>> {
    let numeric =
        |ty: ColumnType| matches!(ty, ColumnType::F64 | ColumnType::I64 | ColumnType::U64);
    let string = |ty: ColumnType| matches!(ty, ColumnType::String);
    match agg {
        Agg::Count => {
            if fields.is_empty() {
                return None;
            }
            let names: Vec<String> = fields
                .iter()
                .map(|(name, _)| format!("count({})", sql_ident(name)))
                .collect();
            Some(vec![format!("({}) AS value", names.join(" + "))])
        }
        Agg::Last => Some(
            fields
                .iter()
                .map(|(name, _)| format!("last({}, _time) AS last_{}", sql_ident(name), name))
                .collect(),
        ),
        Agg::Min | Agg::Max => {
            let func = if agg == Agg::Min { "min" } else { "max" };
            let expressions: Vec<String> = fields
                .iter()
                .filter(|(_, ty)| numeric(*ty) || string(*ty))
                .map(|(name, _)| format!("{func}({}) AS {func}_{}", sql_ident(name), name))
                .collect();
            if expressions.is_empty() {
                None
            } else {
                Some(expressions)
            }
        }
        Agg::Sum | Agg::Avg => {
            let expressions: Vec<String> = fields
                .iter()
                .filter(|(_, ty)| numeric(*ty))
                .map(|(name, _)| {
                    let func = if agg == Agg::Sum { "sum" } else { "avg" };
                    format!(
                        "{func}(CAST({} AS DOUBLE)) AS {func}_{}",
                        sql_ident(name),
                        name
                    )
                })
                .collect();
            if expressions.is_empty() {
                None
            } else {
                Some(expressions)
            }
        }
    }
}

pub fn downsample_query(
    db: &Chronix,
    metric: &str,
    devid: &str,
    start_ms: i64,
    end_ms: i64,
    interval_ms: i64,
    agg: Agg,
    limit: usize,
) -> std::result::Result<Vec<DownsamplePoint>, QueryError> {
    let Some(schema) = db.schema(metric) else {
        return Ok(Vec::new());
    };
    let fields: Vec<(String, ColumnType)> = schema
        .columns()
        .iter()
        .filter(|column| column.role == ColumnRole::Field)
        .map(|column| (column.name.clone(), column.column_type))
        .collect();
    if fields.is_empty() {
        return Ok(Vec::new());
    }

    let has_numeric = fields
        .iter()
        .any(|(_, ty)| matches!(ty, ColumnType::F64 | ColumnType::I64 | ColumnType::U64));
    let has_nonnumeric = fields
        .iter()
        .any(|(_, ty)| !matches!(ty, ColumnType::F64 | ColumnType::I64 | ColumnType::U64));
    if matches!(agg, Agg::Sum | Agg::Avg) && !has_numeric && has_nonnumeric {
        return Err(QueryError::BadRequest(format!(
            "{} requires a numeric field; measurement '{metric}' has none",
            agg.name()
        )));
    }

    let Some(aggregates) = downsample_columns(agg, &fields) else {
        return Err(QueryError::BadRequest(format!(
            "{} is not supported for measurement '{metric}'",
            agg.name()
        )));
    };

    let sql = format!(
        "SELECT time_bucket('{}', _time, 'UTC', {}) AS bucket, {} FROM {} WHERE {} = {} AND {} = {} AND _time >= {} AND _time < {} GROUP BY bucket ORDER BY bucket ASC LIMIT {}",
        interval_literal(interval_ms),
        ts_literal(start_ms).map_err(|e| QueryError::Engine(e.to_string()))?,
        aggregates.join(", "),
        sql_ident(metric),
        TAG_DEVID,
        sql_str(devid),
        TAG_HWID,
        sql_str(HWID),
        ts_literal(start_ms).map_err(|e| QueryError::Engine(e.to_string()))?,
        ts_literal(end_ms).map_err(|e| QueryError::Engine(e.to_string()))?,
        limit
    );
    let batches = db
        .sql(&sql)
        .map_err(|e| QueryError::Engine(e.to_string()))?;
    decode_downsample_batches(&batches, agg).map_err(|e| QueryError::Engine(e.to_string()))
}

fn decode_downsample_batches(batches: &[RecordBatch], agg: Agg) -> Result<Vec<DownsamplePoint>> {
    let mut points = Vec::new();
    for batch in batches {
        let times = time_values_named(batch, "bucket")?;
        let bucket_index = time_column_named(batch, "bucket")?;
        let value_indexes: Vec<usize> = (0..batch.num_columns())
            .filter(|&index| index != bucket_index)
            .collect();
        for row in 0..batch.num_rows() {
            let mut value = None;
            for &index in &value_indexes {
                if let Some(candidate) = value_at(batch.column(index).as_ref(), row)? {
                    value = Some(candidate);
                    break;
                }
            }
            let value = match (agg, value) {
                (Agg::Count, Some(Value::I64(count))) => {
                    let Ok(count) = u64::try_from(count) else {
                        bail!("count returned a negative value: {count}");
                    };
                    Some(Value::U64(count))
                }
                (Agg::Count, None) => Some(Value::U64(0)),
                (Agg::Sum | Agg::Avg, Some(value)) => Some(value),
                (_, value) => value,
            };
            points.push(DownsamplePoint {
                bucket_ms: times[row] / 1_000_000,
                value,
            });
        }
    }
    Ok(points)
}

pub fn schema_field_types(db: &Chronix, metric: &str) -> Option<Vec<(String, ColumnType)>> {
    db.schema(metric).map(|schema| {
        schema
            .columns()
            .iter()
            .filter(|column| column.role == ColumnRole::Field)
            .map(|column| (column.name.clone(), column.column_type))
            .collect()
    })
}
