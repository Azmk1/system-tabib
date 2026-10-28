//! One-off storage profile for an existing metrics database. Development
//! tooling only; it opens the file read-only and prints aggregate sizes, never
//! sample values. It is used to justify a schema change, not by the app.
//!
//! ```sh
//! cargo run --release -p doctor-store --example store_profile -- path/to/metrics.db
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};

fn main() {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("usage: store_profile <metrics.db>");
        std::process::exit(2);
    };
    let path = PathBuf::from(path);
    let connection = Connection::open_with_flags(
        &path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .expect("open read-only");

    let schema: Vec<(String, String)> = connection
        .prepare(
            "SELECT name, COALESCE(sql, '') FROM sqlite_master WHERE sql IS NOT NULL ORDER BY name",
        )
        .expect("schema query")
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("schema rows")
        .collect::<Result<_, _>>()
        .expect("collect schema");
    let rows: i64 = connection
        .query_row("SELECT COUNT(*) FROM metric_sample", [], |row| row.get(0))
        .unwrap_or(0);
    let page_size: i64 = connection
        .query_row("PRAGMA page_size", [], |row| row.get(0))
        .unwrap_or(0);
    let page_count: i64 = connection
        .query_row("PRAGMA page_count", [], |row| row.get(0))
        .unwrap_or(0);
    let freelist: i64 = connection
        .query_row("PRAGMA freelist_count", [], |row| row.get(0))
        .unwrap_or(0);
    let version: i64 = connection
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_meta",
            [],
            |row| row.get(0),
        )
        .unwrap_or(0);
    let mut parts: BTreeMap<String, f64> = BTreeMap::new();
    let (avg_json, max_json, avg_payload, max_payload): (
        Option<f64>,
        Option<i64>,
        Option<f64>,
        Option<i64>,
    ) = if version >= 2 {
        let payload = connection
            .query_row(
                "SELECT AVG(LENGTH(per_core) + LENGTH(disks)),
                            MAX(LENGTH(per_core) + LENGTH(disks)) FROM metric_sample",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap_or((None, None));
        let mut statement = connection
            .prepare("SELECT AVG(LENGTH(per_core)), AVG(LENGTH(disks)) FROM metric_sample")
            .ok();
        if let Some(ref mut statement) = statement
            && let Ok((cores, disks)) = statement.query_row([], |row| {
                Ok((row.get::<_, Option<f64>>(0)?, row.get::<_, Option<f64>>(1)?))
            })
        {
            parts.insert("perCoreBlob".into(), cores.unwrap_or(0.0));
            parts.insert("diskBlob".into(), disks.unwrap_or(0.0));
        }
        (None, None, payload.0, payload.1)
    } else {
        let json = connection
            .query_row(
                "SELECT AVG(LENGTH(detail_json)), MAX(LENGTH(detail_json)) FROM metric_sample",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap_or((None, None));
        if let Ok(mut statement) = connection
            .prepare("SELECT detail_json FROM metric_sample ORDER BY captured_at_ms DESC LIMIT 200")
            && let Ok(rows) = statement.query_map([], |row| row.get::<_, String>(0))
        {
            let mut count = 0u32;
            for json in rows.flatten() {
                let Ok(value) = serde_json::from_str::<serde_json::Value>(&json) else {
                    continue;
                };
                count += 1;
                for key in ["seq", "capturedAtMs", "cpu", "memory", "disks"] {
                    let bytes = value
                        .get(key)
                        .and_then(|v| serde_json::to_string(v).ok())
                        .map_or(0, |v| v.len());
                    *parts.entry(key.to_string()).or_default() += bytes as f64;
                }
                if let Some(cpu) = value.get("cpu") {
                    for key in ["brand", "perCoreUsagePct", "coreCount", "totalUsagePct"] {
                        let bytes = cpu
                            .get(key)
                            .and_then(|v| serde_json::to_string(v).ok())
                            .map_or(0, |v| v.len());
                        *parts.entry(format!("cpu.{key}")).or_default() += bytes as f64;
                    }
                }
            }
            if count > 0 {
                for value in parts.values_mut() {
                    *value /= f64::from(count);
                }
            }
        }
        (json.0, json.1, None, None)
    };

    let mut dbstat: BTreeMap<String, i64> = BTreeMap::new();
    if let Ok(mut statement) =
        connection.prepare("SELECT name, SUM(pgsize) FROM dbstat GROUP BY name ORDER BY 2 DESC")
        && let Ok(rows) = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
    {
        for row in rows.flatten() {
            dbstat.insert(row.0, row.1);
        }
    }

    let main_bytes = std::fs::metadata(&path).map_or(0, |m| m.len());
    let wal_bytes = file_bytes(&path, "-wal");
    let shm_bytes = file_bytes(&path, "-shm");
    let report = serde_json::json!({
        "path": path.display().to_string(),
        "schemaVersion": version,
        "rows": rows,
        "mainBytes": main_bytes,
        "walBytes": wal_bytes,
        "shmBytes": shm_bytes,
        "pageSize": page_size,
        "pageCount": page_count,
        "freelistPages": freelist,
        "freeBytes": freelist * page_size,
        "avgJsonBytes": avg_json,
        "maxJsonBytes": max_json,
        "avgPayloadBytes": avg_payload,
        "maxPayloadBytes": max_payload,
        "payloadPartsAvgBytes": parts,
        "dbstatBytes": dbstat,
        "schema": schema,
    });
    println!("{report:#}");
}

fn file_bytes(path: &Path, suffix: &str) -> u64 {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    std::fs::metadata(PathBuf::from(name)).map_or(0, |m| m.len())
}
