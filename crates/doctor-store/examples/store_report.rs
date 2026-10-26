//! Prints the persisted store's size and row shape. Development tooling only.
//!
//! ```sh
//! cargo run --release -p doctor-store --example store_report -- path/to/metrics.db
//! ```

use std::time::{SystemTime, UNIX_EPOCH};

use doctor_store::{CHART_POINTS, Store, StoreConfig};

fn main() {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("usage: store_report <metrics.db>");
        std::process::exit(2);
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as u64);

    match Store::open(&path, StoreConfig::default()) {
        Ok((store, open)) => {
            let stats = store.stats().expect("stats");
            let points = store.chart_points(now, CHART_POINTS).expect("chart");
            let (avg_detail, max_detail) = store.detail_size_stats().expect("detail sizes");
            let report = serde_json::json!({
                "schemaVersion": open.schema_version,
                "nextSeq": open.next_seq,
                "recoveredFrom": open.recovered_from,
                "rows": stats.rows,
                "oldestMs": stats.oldest_ms,
                "dbBytes": stats.db_bytes,
                "chartPoints": points.len(),
                "avgDetailJsonBytes": avg_detail,
                "maxDetailJsonBytes": max_detail,
            });
            println!("{report}");
        }
        Err(error) => {
            eprintln!("store report failed: {error}");
            std::process::exit(1);
        }
    }
}
