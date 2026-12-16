use std::sync::Arc;

use futures::TryStreamExt;
use lancedb::arrow::arrow_array::{
    Array, FixedSizeListArray, Float32Array, Float64Array, RecordBatch, StringArray,
    types::Float32Type,
};
use lancedb::arrow::arrow_schema::{DataType, Field, Schema};
use lancedb::query::{ExecutableQuery, QueryBase};
use lancedb::{Result, connect};

const DIM: usize = 768;
const DB_URI: &str = "p7-probe-data/sample-lancedb";
const TABLE: &str = "memories_vec";

fn seeded_vectors(rows: usize, dim: usize) -> Vec<Vec<f32>> {
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        // Map top 53 bits to [-1, 1).
        ((state >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0) as f32
    };
    (0..rows)
        .map(|_| (0..dim).map(|_| next()).collect())
        .collect()
}

fn string_col(batch: &RecordBatch, name: &str) -> Vec<String> {
    match batch.column_by_name(name) {
        Some(col) => match col.as_any().downcast_ref::<StringArray>() {
            Some(arr) => (0..arr.len())
                .map(|i| {
                    if arr.is_null(i) {
                        "<null>".to_string()
                    } else {
                        arr.value(i).to_string()
                    }
                })
                .collect(),
            None => vec![format!("<non-string column {name}>"); batch.num_rows()],
        },
        None => vec!["<missing>".to_string(); batch.num_rows()],
    }
}

fn distance_col(batch: &RecordBatch) -> Vec<String> {
    for name in ["_distance", "distance"] {
        if let Some(col) = batch.column_by_name(name) {
            if let Some(arr) = col.as_any().downcast_ref::<Float32Array>() {
                return (0..arr.len()).map(|i| arr.value(i).to_string()).collect();
            }
            if let Some(arr) = col.as_any().downcast_ref::<Float64Array>() {
                return (0..arr.len()).map(|i| arr.value(i).to_string()).collect();
            }
            return vec![format!("<distance column {name} non-float>")];
        }
    }
    vec!["<no distance column>".to_string(); batch.num_rows()]
}

fn print_batches(label: &str, batches: &[RecordBatch]) {
    println!("{label}_BATCHES={}", batches.len());
    for (bi, batch) in batches.iter().enumerate() {
        let chunks = string_col(batch, "chunk_id");
        let mems = string_col(batch, "memory_id");
        let wss = string_col(batch, "workspace_id");
        let dists = distance_col(batch);
        for i in 0..batch.num_rows() {
            println!(
                "{label}[batch={bi} row={i}] chunk_id={} memory_id={} workspace_id={} distance={}",
                chunks.get(i).map(|s| s.as_str()).unwrap_or("?"),
                mems.get(i).map(|s| s.as_str()).unwrap_or("?"),
                wss.get(i).map(|s| s.as_str()).unwrap_or("?"),
                dists.get(i).map(|s| s.as_str()).unwrap_or("?"),
            );
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let reopen = std::env::args().any(|a| a == "--reopen" || a == "reopen");
    println!("MODE={}", if reopen { "reopen" } else { "create" });
    println!("DB_URI={DB_URI}");
    println!("DIM={DIM}");

    if reopen {
        let db = connect(DB_URI).execute().await?;
        let tbl = db.open_table(TABLE).execute().await?;
        let n = tbl.count_rows(None).await?;
        println!("REOPEN_COUNT_ROWS={n}");
        let n_ws_a = tbl
            .count_rows(Some("workspace_id = 'ws-a'".to_string()))
            .await?;
        println!("REOPEN_COUNT_WS_A={n_ws_a}");
        println!("REOPEN_OK");
        return Ok(());
    }

    if std::path::Path::new("p7-probe-data").exists() {
        std::fs::remove_dir_all("p7-probe-data").unwrap();
    }
    let db = connect(DB_URI).execute().await?;
    println!("CONNECTED_OK tables={:?}", db.table_names().execute().await?);

    let rows = 8usize;
    let vectors = seeded_vectors(rows, DIM);
    let chunk_ids: Vec<String> = (0..rows).map(|i| format!("chunk-{i}")).collect();
    let memory_ids: Vec<String> = (0..rows).map(|i| format!("mem-{i}")).collect();
    let workspace_ids: Vec<String> = (0..rows)
        .map(|i| if i % 2 == 0 { "ws-a" } else { "ws-b" }.to_string())
        .collect();

    let schema = Arc::new(Schema::new(vec![
        Field::new("chunk_id", DataType::Utf8, false),
        Field::new("memory_id", DataType::Utf8, false),
        Field::new("workspace_id", DataType::Utf8, false),
        Field::new(
            "vector",
            DataType::FixedSizeList(
                Arc::new(Field::new("item", DataType::Float32, true)),
                DIM as i32,
            ),
            false,
        ),
    ]));

    let batch = RecordBatch::try_new(
        schema,
        vec![
            Arc::new(StringArray::from_iter_values(
                chunk_ids.iter().map(|s| s.as_str()),
            )),
            Arc::new(StringArray::from_iter_values(
                memory_ids.iter().map(|s| s.as_str()),
            )),
            Arc::new(StringArray::from_iter_values(
                workspace_ids.iter().map(|s| s.as_str()),
            )),
            Arc::new(
                FixedSizeListArray::from_iter_primitive::<Float32Type, _, _>(
                    vectors
                        .iter()
                        .map(|v| Some(v.iter().copied().map(Some).collect::<Vec<_>>())),
                    DIM as i32,
                ),
            ),
        ],
    )?;
    println!("INSERT_ATTEMPT rows={rows} dim={DIM}");

    let tbl = db.create_table(TABLE, batch).execute().await?;
    println!("CREATE_TABLE_OK table={TABLE}");
    println!("COUNT_AFTER_CREATE={}", tbl.count_rows(None).await?);

    // Nearest neighbour from row 0's vector, limit 2.
    let nn: Vec<RecordBatch> = tbl
        .query()
        .limit(2)
        .nearest_to(vectors[0].as_slice())?
        .execute()
        .await?
        .try_collect()
        .await?;
    print_batches("NN", &nn);

    // Filtered NN: query from row 1 (ws-b), filter to ws-a only.
    let filtered: Vec<RecordBatch> = tbl
        .query()
        .limit(2)
        .only_if("workspace_id = 'ws-a'")
        .nearest_to(vectors[1].as_slice())?
        .execute()
        .await?
        .try_collect()
        .await?;
    print_batches("NN_FILTERED_WS_A", &filtered);

    // Index attempt: tiny table, expect possible failure; do not abort probe.
    match tbl
        .create_index(&["vector"], lancedb::index::Index::Auto)
        .execute()
        .await
    {
        Ok(_) => println!("INDEX_AUTO_OK"),
        Err(e) => println!("INDEX_AUTO_ERR {e:?}"),
    }

    // Update one row.
    let upd = tbl
        .update()
        .only_if("chunk_id = 'chunk-1'")
        .column("workspace_id", "'ws-updated'")
        .execute()
        .await?;
    println!(
        "UPDATE_OK rows_updated={} version={}",
        upd.rows_updated, upd.version
    );

    // Delete one row.
    let del = tbl.delete("chunk_id = 'chunk-7'").await?;
    println!(
        "DELETE_OK num_deleted_rows={} version={}",
        del.num_deleted_rows, del.version
    );

    println!("COUNT_AFTER_UPDATE_DELETE={}", tbl.count_rows(None).await?);
    println!("PROBE_OK");
    Ok(())
}
