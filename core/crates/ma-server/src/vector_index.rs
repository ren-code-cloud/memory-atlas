//! Repository-isolated LanceDB vector index (EMB-04, EMB-10).
//!
//! One table per embedding space under an opaque owner namespace. The index is
//! derived and rebuildable from canonical Markdown. Records are keyed by the
//! deterministic vector identity, so re-indexing the same document converges
//! on one row and duplicate prevention is structural.
//!
//! The directory layout is `<root>/<namespace>/<space prefix>/vectors.lance`.
//! Both the namespace and the space are 64-character lowercase hex digests, so
//! no caller-controlled text can escape the root.

use std::path::{Path, PathBuf};

use futures::TryStreamExt;
use lancedb::arrow::arrow_array::{
    types::Float32Type, Array, FixedSizeListArray, Float32Array, Int64Array, RecordBatch,
    RecordBatchIterator, StringArray,
};
use lancedb::arrow::arrow_schema::{DataType, Field, Schema};
use lancedb::query::{ExecutableQuery, QueryBase, Select};
use lancedb::{connect, Table};

/// Table name inside one space directory.
const TABLE: &str = "vectors";

/// Sanitized vector index failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VectorError {
    /// A caller value is malformed, unbounded or not a trusted digest.
    InvalidInput,
    /// The index backend is unavailable or failed.
    Unavailable,
    /// The stored index does not match the requested space.
    Incompatible,
    /// No `vectors.lance` dataset exists for this space yet. Search
    /// reports this distinctly (instead of an empty success) so the
    /// caller can decide from ledger history whether the space is
    /// legitimately empty or work was lost. Present-but-corrupt or
    /// unopenable datasets stay `Unavailable`.
    IndexMissing,
}

impl std::fmt::Display for VectorError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::InvalidInput => "the vector request is invalid",
            Self::Unavailable => "the vector index is unavailable",
            Self::Incompatible => "the vector index does not match the requested space",
            Self::IndexMissing => "the vector index does not exist yet",
        })
    }
}

impl std::error::Error for VectorError {}

/// One validated vector row. The vector identity is the primary key.
#[derive(Debug, Clone, PartialEq)]
pub struct VectorRecord {
    pub vector_id: String,
    pub memory: String,
    pub revision: i64,
    pub content_hash: String,
    pub vector: Vec<f32>,
}

/// One nearest-neighbour hit. Distance is measured by LanceDB, never invented.
#[derive(Debug, Clone, PartialEq)]
pub struct VectorHit {
    pub vector_id: String,
    pub memory: String,
    pub content_hash: String,
    pub revision: i64,
    pub distance: f32,
}

/// Bounded vector index handle. It owns no connection; each operation opens
/// its own repository-scoped database.
#[derive(Debug, Clone)]
pub struct VectorIndex {
    root: PathBuf,
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn valid_field(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

/// Dimension of the stored `vector` column, when the table has one.
async fn stored_dimensions(table: &Table) -> Result<Option<usize>, VectorError> {
    let schema = table.schema().await.map_err(|_| VectorError::Unavailable)?;
    match schema.field_with_name("vector") {
        Ok(field) => match field.data_type() {
            DataType::FixedSizeList(_, dimension) => Ok(Some(*dimension as usize)),
            _ => Err(VectorError::Incompatible),
        },
        Err(_) => Ok(None),
    }
}

fn schema(dimensions: usize) -> Schema {
    Schema::new(vec![
        Field::new("vector_id", DataType::Utf8, false),
        Field::new("memory", DataType::Utf8, false),
        Field::new("revision", DataType::Int64, false),
        Field::new("content_hash", DataType::Utf8, false),
        Field::new(
            "vector",
            DataType::FixedSizeList(
                std::sync::Arc::new(Field::new("item", DataType::Float32, true)),
                dimensions as i32,
            ),
            false,
        ),
    ])
}

/// Whether the space holds a committed dataset. LanceDB creates the directory
/// before the first manifest, so the directory alone does not prove one exists.
fn dataset_committed(directory: &Path) -> Result<bool, VectorError> {
    let dataset = directory.join(format!("{TABLE}.lance"));
    match std::fs::metadata(&dataset) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Err(VectorError::Unavailable),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err(VectorError::Unavailable),
    }
    match std::fs::read_dir(dataset.join("_versions")) {
        Ok(entries) => Ok(entries
            .flatten()
            .any(|entry| entry.file_name().to_string_lossy().ends_with(".manifest"))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(VectorError::Unavailable),
    }
}

impl VectorIndex {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn directory(&self, namespace: &str, space: &str) -> Result<PathBuf, VectorError> {
        if !valid_digest(namespace) || !valid_digest(space) {
            return Err(VectorError::InvalidInput);
        }
        Ok(self.root.join(namespace).join(&space[..16]))
    }

    /// Opens an existing space table without creating directories or tables.
    ///
    /// A missing space directory or uncommitted `vectors.lance` dataset reports
    /// `VectorError::IndexMissing`; any real I/O, permission, type-mismatch,
    /// or corruption failure reports `VectorError::Unavailable`.
    async fn open_existing(
        &self,
        namespace: &str,
        space: &str,
    ) -> Result<(lancedb::Connection, Table), VectorError> {
        let directory = self.directory(namespace, space)?;
        match std::fs::metadata(&directory) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Err(VectorError::Unavailable),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(VectorError::IndexMissing);
            }
            Err(_) => return Err(VectorError::Unavailable),
        }
        if !dataset_committed(&directory)? {
            return Err(VectorError::IndexMissing);
        }
        let uri = directory.to_str().ok_or(VectorError::InvalidInput)?;
        let database = connect(uri)
            .execute()
            .await
            .map_err(|_| VectorError::Unavailable)?;
        let table = database
            .open_table(TABLE)
            .execute()
            .await
            .map_err(|_| VectorError::Unavailable)?;
        Ok((database, table))
    }

    /// Inserts or replaces records. All vectors must share one dimension.
    pub async fn upsert(
        &self,
        namespace: &str,
        space: &str,
        dimensions: usize,
        records: &[VectorRecord],
    ) -> Result<(), VectorError> {
        if records.is_empty() || dimensions == 0 {
            return Err(VectorError::InvalidInput);
        }
        let mut seen = std::collections::HashSet::new();
        for record in records {
            if !valid_digest(&record.vector_id)
                || !valid_field(&record.memory, 128)
                || !valid_field(&record.content_hash, 128)
                || record.revision < 1
                || record.vector.len() != dimensions
                || !record.vector.iter().all(|value| value.is_finite())
                || !seen.insert(record.vector_id.as_str())
            {
                return Err(VectorError::InvalidInput);
            }
        }
        let schema_ref = std::sync::Arc::new(schema(dimensions));
        let batch = RecordBatch::try_new(
            schema_ref.clone(),
            vec![
                std::sync::Arc::new(StringArray::from_iter_values(
                    records.iter().map(|record| record.vector_id.as_str()),
                )),
                std::sync::Arc::new(StringArray::from_iter_values(
                    records.iter().map(|record| record.memory.as_str()),
                )),
                std::sync::Arc::new(Int64Array::from_iter_values(
                    records.iter().map(|record| record.revision),
                )),
                std::sync::Arc::new(StringArray::from_iter_values(
                    records.iter().map(|record| record.content_hash.as_str()),
                )),
                std::sync::Arc::new(
                    FixedSizeListArray::from_iter_primitive::<Float32Type, _, _>(
                        records.iter().map(|record| {
                            Some(record.vector.iter().copied().map(Some).collect::<Vec<_>>())
                        }),
                        dimensions as i32,
                    ),
                ),
            ],
        )
        .map_err(|_| VectorError::InvalidInput)?;

        let directory = self.directory(namespace, space)?;
        std::fs::create_dir_all(&directory).map_err(|_| VectorError::Unavailable)?;
        let uri = directory.to_str().ok_or(VectorError::InvalidInput)?;
        let database = connect(uri)
            .execute()
            .await
            .map_err(|_| VectorError::Unavailable)?;
        let dataset_exists = dataset_committed(&directory)?;
        let table = match database.open_table(TABLE).execute().await {
            Ok(table) => table,
            Err(_) if !dataset_exists => {
                match database.create_table(TABLE, batch.clone()).execute().await {
                    Ok(_) => return Ok(()),
                    // A concurrent caller may have created the table first:
                    // retry open_table once and fall through to merge_insert.
                    Err(_) => database
                        .open_table(TABLE)
                        .execute()
                        .await
                        .map_err(|_| VectorError::Unavailable)?,
                }
            }
            Err(_) => return Err(VectorError::Unavailable),
        };
        if let Some(stored) = stored_dimensions(&table).await? {
            if stored != dimensions {
                return Err(VectorError::InvalidInput);
            }
        }
        let mut merge = table.merge_insert(&["vector_id"]);
        merge
            .when_matched_update_all(None)
            .when_not_matched_insert_all();
        merge
            .execute(Box::new(RecordBatchIterator::new(
                vec![Ok(batch)],
                schema_ref,
            )))
            .await
            .map_err(|_| VectorError::Unavailable)?;
        Ok(())
    }

    /// Bounded nearest-neighbour search inside one space.
    pub async fn search(
        &self,
        namespace: &str,
        space: &str,
        dimensions: usize,
        query: &[f32],
        limit: usize,
    ) -> Result<Vec<VectorHit>, VectorError> {
        if limit == 0
            || limit > 100
            || query.len() != dimensions
            || !query.iter().all(|value| value.is_finite())
        {
            return Err(VectorError::InvalidInput);
        }
        // A missing table (no `vectors.lance` dataset) is reported as
        // `IndexMissing`, never an empty success: the caller consults
        // ledger history to tell a legitimately empty space apart from
        // lost indexing work (MA-MVP-A-R1). Present-but-corrupt or
        // unopenable datasets stay `Unavailable`.
        let (_, table) = self.open_existing(namespace, space).await?;
        if let Some(stored) = stored_dimensions(&table).await? {
            if stored != dimensions {
                return Err(VectorError::InvalidInput);
            }
        }
        let batches: Vec<RecordBatch> = table
            .query()
            .limit(limit)
            .nearest_to(query)
            .map_err(|_| VectorError::InvalidInput)?
            .execute()
            .await
            .map_err(|_| VectorError::Unavailable)?
            .try_collect()
            .await
            .map_err(|_| VectorError::Unavailable)?;
        let mut hits = Vec::new();
        for batch in batches {
            let strings = |name: &str| -> Option<Vec<String>> {
                let column = batch.column_by_name(name)?;
                let array = column.as_any().downcast_ref::<StringArray>()?;
                Some(
                    (0..array.len())
                        .map(|index| array.value(index).to_owned())
                        .collect(),
                )
            };
            let revisions: Vec<i64> = batch
                .column_by_name("revision")
                .and_then(|column| column.as_any().downcast_ref::<Int64Array>())
                .map(|array| (0..array.len()).map(|index| array.value(index)).collect())
                .ok_or(VectorError::Incompatible)?;
            let distances: Vec<f32> = batch
                .column_by_name("_distance")
                .and_then(|column| column.as_any().downcast_ref::<Float32Array>())
                .map(|array| (0..array.len()).map(|index| array.value(index)).collect())
                .ok_or(VectorError::Incompatible)?;
            let ids = strings("vector_id").ok_or(VectorError::Incompatible)?;
            let memories = strings("memory").ok_or(VectorError::Incompatible)?;
            let hashes = strings("content_hash").ok_or(VectorError::Incompatible)?;
            for index in 0..ids.len() {
                hits.push(VectorHit {
                    vector_id: ids[index].clone(),
                    memory: memories[index].clone(),
                    content_hash: hashes[index].clone(),
                    revision: revisions[index],
                    distance: distances[index],
                });
            }
        }
        Ok(hits)
    }

    /// Removes every vector of one memory in a space. Idempotent when the
    /// index is absent (`IndexMissing`); real backend failures propagate.
    pub async fn delete_memory(
        &self,
        namespace: &str,
        space: &str,
        memory: &str,
    ) -> Result<(), VectorError> {
        if !valid_field(memory, 128) || memory.contains('\'') {
            return Err(VectorError::InvalidInput);
        }
        let (_, table) = match self.open_existing(namespace, space).await {
            Ok(opened) => opened,
            Err(VectorError::IndexMissing) => return Ok(()),
            Err(error) => return Err(error),
        };
        table
            .delete(&format!("memory = '{memory}'"))
            .await
            .map_err(|_| VectorError::Unavailable)?;
        Ok(())
    }

    /// Removes exactly one vector row by its deterministic identity.
    /// Idempotent when the index is absent (`IndexMissing`); real backend
    /// failures propagate.
    pub async fn delete_vector(
        &self,
        namespace: &str,
        space: &str,
        vector_id: &str,
    ) -> Result<(), VectorError> {
        if !valid_digest(vector_id) {
            return Err(VectorError::InvalidInput);
        }
        let (_, table) = match self.open_existing(namespace, space).await {
            Ok(opened) => opened,
            Err(VectorError::IndexMissing) => return Ok(()),
            Err(error) => return Err(error),
        };
        table
            .delete(&format!("vector_id = '{vector_id}'"))
            .await
            .map_err(|_| VectorError::Unavailable)?;
        Ok(())
    }

    /// Removes every vector of one memory except `keep_vector_id`.
    /// Idempotent when the index is absent (`IndexMissing`); real backend
    /// failures propagate.
    pub async fn delete_memory_except(
        &self,
        namespace: &str,
        space: &str,
        memory: &str,
        keep_vector_id: &str,
    ) -> Result<(), VectorError> {
        if !valid_field(memory, 128) || memory.contains('\'') || !valid_digest(keep_vector_id) {
            return Err(VectorError::InvalidInput);
        }
        let (_, table) = match self.open_existing(namespace, space).await {
            Ok(opened) => opened,
            Err(VectorError::IndexMissing) => return Ok(()),
            Err(error) => return Err(error),
        };
        table
            .delete(&format!(
                "memory = '{memory}' AND vector_id <> '{keep_vector_id}'"
            ))
            .await
            .map_err(|_| VectorError::Unavailable)?;
        Ok(())
    }

    /// Removes vectors of `memory_id` strictly older than `keep_revision`, or
    /// at `keep_revision` with a different `vector_id`.
    ///
    /// A lagging worker for an older revision can never delete a newer
    /// revision's vector because rows with `revision > keep_revision` are
    /// never matched. Idempotent when the index is absent (`IndexMissing`);
    /// real backend failures propagate.
    pub async fn delete_memory_older_than(
        &self,
        namespace_id: &str,
        space_key: &str,
        memory_id: &str,
        keep_revision: i64,
        keep_vector_id: &str,
    ) -> Result<(), VectorError> {
        if !valid_field(memory_id, 128)
            || memory_id.contains('\'')
            || keep_revision < 1
            || !valid_digest(keep_vector_id)
        {
            return Err(VectorError::InvalidInput);
        }
        let (_, table) = match self.open_existing(namespace_id, space_key).await {
            Ok(opened) => opened,
            Err(VectorError::IndexMissing) => return Ok(()),
            Err(error) => return Err(error),
        };
        let predicate = format!(
            "memory = '{memory_id}' AND (revision < {keep_revision} OR (revision = {keep_revision} AND vector_id <> '{keep_vector_id}'))"
        );
        table
            .delete(&predicate)
            .await
            .map_err(|_| VectorError::Unavailable)?;
        Ok(())
    }

    /// Number of indexed rows in one space. Returns `Ok(0)` only when the
    /// index is absent (`IndexMissing`); real backend failures propagate.
    pub async fn count(&self, namespace: &str, space: &str) -> Result<usize, VectorError> {
        match self.open_existing(namespace, space).await {
            Ok((_, table)) => table
                .count_rows(None)
                .await
                .map_err(|_| VectorError::Unavailable),
            Err(VectorError::IndexMissing) => Ok(0),
            Err(error) => Err(error),
        }
    }

    /// Every stored vector id in one space, without loading the vectors.
    /// Returns an empty list only when the index is absent (`IndexMissing`).
    pub async fn vector_ids(
        &self,
        namespace: &str,
        space: &str,
    ) -> Result<Vec<String>, VectorError> {
        let table = match self.open_existing(namespace, space).await {
            Ok((_, table)) => table,
            Err(VectorError::IndexMissing) => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut stream = table
            .query()
            .select(Select::columns(&["vector_id"]))
            .execute()
            .await
            .map_err(|_| VectorError::Unavailable)?;
        let mut ids = Vec::new();
        while let Some(batch) = stream
            .try_next()
            .await
            .map_err(|_| VectorError::Unavailable)?
        {
            let column = batch
                .column_by_name("vector_id")
                .and_then(|c| c.as_any().downcast_ref::<StringArray>())
                .ok_or(VectorError::Incompatible)?;
            ids.extend(column.iter().flatten().map(str::to_owned));
        }
        Ok(ids)
    }

    /// Drops every row of one space. The space directory and schema stay.
    /// Returns `Ok(())` only when the index is absent (`IndexMissing`); real
    /// backend failures propagate.
    pub async fn clear(&self, namespace: &str, space: &str) -> Result<(), VectorError> {
        match self.open_existing(namespace, space).await {
            Ok((_, table)) => table
                .delete("memory IS NOT NULL")
                .await
                .map(|_| ())
                .map_err(|_| VectorError::Unavailable),
            Err(VectorError::IndexMissing) => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// Reads up to `limit` existing local embedding records from one space for
    /// derived read-only relationship discovery (MA-DAILY-06). Never mutates
    /// the index or canonical Markdown.
    pub async fn load_records(
        &self,
        namespace: &str,
        space: &str,
        limit: usize,
    ) -> Result<Vec<VectorRecord>, VectorError> {
        let table = match self.open_existing(namespace, space).await {
            Ok((_, table)) => table,
            Err(VectorError::Unavailable | VectorError::IndexMissing) => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut stream = table
            .query()
            .limit(limit)
            .execute()
            .await
            .map_err(|_| VectorError::Unavailable)?;
        let mut records = Vec::new();
        while let Some(batch) = stream
            .try_next()
            .await
            .map_err(|_| VectorError::Unavailable)?
        {
            let vector_ids = batch
                .column_by_name("vector_id")
                .and_then(|c| c.as_any().downcast_ref::<StringArray>())
                .ok_or(VectorError::Incompatible)?;
            let memories = batch
                .column_by_name("memory")
                .and_then(|c| c.as_any().downcast_ref::<StringArray>())
                .ok_or(VectorError::Incompatible)?;
            let revisions = batch
                .column_by_name("revision")
                .and_then(|c| c.as_any().downcast_ref::<Int64Array>())
                .ok_or(VectorError::Incompatible)?;
            let hashes = batch
                .column_by_name("content_hash")
                .and_then(|c| c.as_any().downcast_ref::<StringArray>())
                .ok_or(VectorError::Incompatible)?;
            let vectors = batch
                .column_by_name("vector")
                .and_then(|c| c.as_any().downcast_ref::<FixedSizeListArray>())
                .ok_or(VectorError::Incompatible)?;

            for row in 0..batch.num_rows() {
                if vector_ids.is_null(row)
                    || memories.is_null(row)
                    || revisions.is_null(row)
                    || hashes.is_null(row)
                    || vectors.is_null(row)
                {
                    continue;
                }
                let list_val = vectors.value(row);
                let floats = list_val
                    .as_any()
                    .downcast_ref::<Float32Array>()
                    .ok_or(VectorError::Incompatible)?;
                let vec_data: Vec<f32> = (0..floats.len()).map(|i| floats.value(i)).collect();
                records.push(VectorRecord {
                    vector_id: vector_ids.value(row).to_owned(),
                    memory: memories.value(row).to_owned(),
                    revision: revisions.value(row),
                    content_hash: hashes.value(row).to_owned(),
                    vector: vec_data,
                });
            }
        }
        Ok(records)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn namespace() -> String {
        "a".repeat(64)
    }

    fn space() -> String {
        "b".repeat(64)
    }

    #[test]
    fn rejects_untrusted_digests_and_shapes() {
        let index = VectorIndex::new(std::env::temp_dir().join("mvp03-vector-unit"));
        assert_eq!(
            index.directory("../escape", &space()).unwrap_err(),
            VectorError::InvalidInput
        );
        assert_eq!(
            index.directory(&namespace(), "short").unwrap_err(),
            VectorError::InvalidInput
        );
        assert!(index.directory(&namespace(), &space()).is_ok());
    }

    /// R1-03: LanceDB creates `vectors.lance` before it commits the first
    /// manifest. A reader in that window must see a missing index, and a crash
    /// in that window must not block every later write.
    #[tokio::test]
    async fn r1_03_half_created_dataset_reads_as_missing_and_is_recreated() {
        let root = std::env::temp_dir().join(format!("r1-03-half-created-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let index = VectorIndex::new(&root);
        let dataset = index
            .directory(&namespace(), &space())
            .unwrap()
            .join(format!("{TABLE}.lance"));
        std::fs::create_dir_all(dataset.join("data")).unwrap();

        assert_eq!(index.count(&namespace(), &space()).await, Ok(0));
        let record = VectorRecord {
            vector_id: "c".repeat(64),
            memory: "memory".to_owned(),
            revision: 1,
            content_hash: "d".repeat(64),
            vector: vec![1.0, 0.0],
        };
        assert_eq!(
            index.upsert(&namespace(), &space(), 2, &[record]).await,
            Ok(())
        );
        assert_eq!(index.count(&namespace(), &space()).await, Ok(1));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn schema_is_fixed_to_the_space_dimension() {
        let schema = schema(768);
        assert_eq!(schema.fields().len(), 5);
        assert_eq!(
            schema.field_with_name("vector").unwrap().data_type(),
            &DataType::FixedSizeList(
                std::sync::Arc::new(Field::new("item", DataType::Float32, true)),
                768
            )
        );
    }

    fn temp_root() -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let base = std::env::temp_dir().join("mvp03-vector-tests");
        std::fs::create_dir_all(&base).expect("create vector test base dir");
        for _ in 0..64 {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
            let candidate = base.join(format!("run-{}-{nanos:x}-{seq:x}", std::process::id()));
            match std::fs::create_dir(&candidate) {
                Ok(()) => return candidate,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create unique vector test dir: {error}"),
            }
        }
        panic!("could not create unique vector test dir after 64 attempts");
    }

    fn vector(seed: f32, dimensions: usize) -> Vec<f32> {
        (0..dimensions)
            .map(|index| seed + index as f32 * 0.001)
            .collect()
    }

    fn record(id: char, memory: &str, seed: f32) -> VectorRecord {
        VectorRecord {
            vector_id: id.to_string().repeat(64),
            memory: memory.to_owned(),
            revision: 1,
            content_hash: format!("hash-{memory}"),
            vector: vector(seed, 8),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn upsert_search_delete_clear_and_reopen_are_consistent() {
        let root = temp_root();
        let index = VectorIndex::new(&root);
        let namespace = "a".repeat(64);
        let space = "b".repeat(64);
        let records = vec![record('1', "m-1", 0.0), record('2', "m-2", 1.0)];

        index
            .upsert(&namespace, &space, 8, &records)
            .await
            .expect("upsert");
        assert_eq!(index.count(&namespace, &space).await.expect("count"), 2);

        // Re-upserting the same identity converges on one row.
        index
            .upsert(&namespace, &space, 8, &records[..1])
            .await
            .expect("duplicate upsert");
        assert_eq!(index.count(&namespace, &space).await.expect("count"), 2);

        let hits = index
            .search(&namespace, &space, 8, &vector(1.0, 8), 2)
            .await
            .expect("search");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].memory, "m-2", "nearest first");
        assert!(hits[0].distance <= hits[1].distance);

        // A fresh handle sees the persisted rows.
        let reopened = VectorIndex::new(&root);
        assert_eq!(reopened.count(&namespace, &space).await.expect("reopen"), 2);
        reopened
            .delete_memory(&namespace, &space, "m-1")
            .await
            .expect("delete");
        assert_eq!(reopened.count(&namespace, &space).await.expect("count"), 1);
        reopened.clear(&namespace, &space).await.expect("clear");
        assert_eq!(reopened.count(&namespace, &space).await.expect("count"), 0);

        // A different dimension never reaches storage.
        assert_eq!(
            index
                .upsert(&namespace, &space, 4, &records[..1])
                .await
                .unwrap_err(),
            VectorError::InvalidInput
        );
        assert_eq!(
            index
                .search(&namespace, &space, 4, &vector(0.0, 4), 1)
                .await
                .unwrap_err(),
            VectorError::InvalidInput
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn idx05_delete_memory_except_keeps_only_new_revision_and_delete_vector_is_exact() {
        let root = temp_root();
        let index = VectorIndex::new(&root);
        let namespace = "a".repeat(64);
        let space = "b".repeat(64);
        let mut old = record('1', "m-1", 0.0);
        old.revision = 1;
        let mut new = record('2', "m-1", 1.0);
        new.revision = 2;
        let other = record('3', "m-2", 2.0);
        index
            .upsert(&namespace, &space, 8, &[old, new.clone(), other])
            .await
            .expect("upsert revisions");
        assert_eq!(index.count(&namespace, &space).await.expect("count"), 3);

        index
            .delete_memory_except(&namespace, &space, "m-1", &new.vector_id)
            .await
            .expect("delete except keep");
        assert_eq!(
            index.count(&namespace, &space).await.expect("count"),
            2,
            "stale revision row removed, new revision and other memory kept"
        );
        let hits = index
            .search(&namespace, &space, 8, &vector(1.0, 8), 10)
            .await
            .expect("search");
        let m1: Vec<_> = hits.iter().filter(|hit| hit.memory == "m-1").collect();
        assert_eq!(m1.len(), 1);
        assert_eq!(m1[0].revision, 2);
        assert_eq!(m1[0].vector_id, new.vector_id);

        index
            .delete_vector(&namespace, &space, &new.vector_id)
            .await
            .expect("delete vector");
        assert_eq!(index.count(&namespace, &space).await.expect("count"), 1);
        assert_eq!(
            index
                .delete_vector(&namespace, &space, &"z".repeat(64))
                .await,
            Err(VectorError::InvalidInput)
        );
        assert_eq!(
            index
                .delete_memory_except(&namespace, &space, "m'bad", &new.vector_id)
                .await,
            Err(VectorError::InvalidInput)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// MVP-03D corruption behavior: a present-but-garbage
    /// `vectors.lance` dataset is a backend failure, never a silent
    /// empty result. Search fails closed as `Unavailable`: the dataset
    /// path exists but cannot be opened or read as a LanceDB table, so
    /// `search` maps the failure instead of returning `Ok(vec![])`
    /// (a present, readable but empty table) or `IndexMissing`
    /// (reserved for a genuinely absent dataset). Whether LanceDB
    /// fails at connect/open time or lazily at schema/query time,
    /// every failure branch in `search` maps to `Unavailable` here.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn corrupted_lance_dataset_search_fails_closed_as_unavailable() {
        let root = temp_root();
        let index = VectorIndex::new(&root);
        let namespace = "a".repeat(64);
        let space = "b".repeat(64);
        index
            .upsert(&namespace, &space, 8, &[record('1', "m-1", 0.0)])
            .await
            .expect("upsert healthy row");
        assert_eq!(
            index
                .search(&namespace, &space, 8, &vector(0.0, 8), 4)
                .await
                .expect("healthy search")
                .len(),
            1,
            "healthy dataset searches before corruption"
        );

        // Replace the whole dataset directory with a garbage file at
        // the same path: present, so `search` must not treat it as an
        // absent (missing) index.
        let dataset = index
            .directory(&namespace, &space)
            .expect("space directory")
            .join("vectors.lance");
        std::fs::remove_dir_all(&dataset).expect("remove dataset");
        std::fs::write(&dataset, b"MVP03D garbage, not a LanceDB dataset")
            .expect("write garbage dataset");

        assert_eq!(
            index
                .search(&namespace, &space, 8, &vector(0.0, 8), 4)
                .await
                .unwrap_err(),
            VectorError::Unavailable,
            "corrupted present dataset fails closed, never Ok(empty) or a panic"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// MA-MVP-A-R1: a space with no `vectors.lance` dataset yet is
    /// `IndexMissing`, whether the space directory is wholly absent or
    /// exists without the dataset. It never reads as an empty success;
    /// the caller decides from ledger history whether that is a
    /// legitimately empty space. `count` keeps its idempotent zero.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn missing_dataset_search_is_index_missing_not_empty_ok() {
        let root = temp_root();
        let index = VectorIndex::new(&root);
        let namespace = "a".repeat(64);
        let space = "b".repeat(64);

        assert_eq!(
            index
                .search(&namespace, &space, 8, &vector(0.0, 8), 4)
                .await
                .unwrap_err(),
            VectorError::IndexMissing,
            "absent space directory is missing, not empty-ok"
        );
        assert_eq!(
            index.count(&namespace, &space).await.expect("count"),
            0,
            "count stays idempotent zero for a missing index"
        );

        let directory = index
            .directory(&namespace, &space)
            .expect("space directory");
        std::fs::create_dir_all(&directory).expect("create empty space directory");
        assert_eq!(
            index
                .search(&namespace, &space, 8, &vector(0.0, 8), 4)
                .await
                .unwrap_err(),
            VectorError::IndexMissing,
            "directory without a dataset is missing, not empty-ok"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn r1_03_delete_memory_older_than_never_deletes_newer_revision() {
        let root = temp_root();
        let index = VectorIndex::new(&root);
        let namespace = "a".repeat(64);
        let space = "b".repeat(64);

        let mut rev1 = record('1', "m-1", 0.0);
        rev1.revision = 1;
        let mut rev2_alt = record('2', "m-1", 0.5);
        rev2_alt.revision = 2;
        let mut rev2 = record('3', "m-1", 1.0);
        rev2.revision = 2;
        let mut rev3 = record('4', "m-1", 1.5);
        rev3.revision = 3;
        let other = record('5', "m-2", 2.0);

        index
            .upsert(
                &namespace,
                &space,
                8,
                &[
                    rev1.clone(),
                    rev2_alt.clone(),
                    rev2.clone(),
                    rev3.clone(),
                    other.clone(),
                ],
            )
            .await
            .expect("upsert");
        assert_eq!(index.count(&namespace, &space).await.expect("count"), 5);

        // A lagging rev1 worker cleaning up older than rev1 must NOT touch rev2 or rev3.
        index
            .delete_memory_older_than(&namespace, &space, "m-1", 1, &rev1.vector_id)
            .await
            .expect("lagging rev1 prune");
        assert_eq!(
            index.count(&namespace, &space).await.expect("count"),
            5,
            "lagging rev1 prune never deletes higher revisions"
        );

        // Pruning at rev2 removes rev1 and rev2_alt, while preserving rev2, rev3, and m-2.
        index
            .delete_memory_older_than(&namespace, &space, "m-1", 2, &rev2.vector_id)
            .await
            .expect("rev2 prune");
        assert_eq!(index.count(&namespace, &space).await.expect("count"), 3);

        let hits = index
            .search(&namespace, &space, 8, &vector(1.0, 8), 10)
            .await
            .expect("search");
        let mut surviving: Vec<(String, i64, String)> = hits
            .into_iter()
            .map(|h| (h.memory, h.revision, h.vector_id))
            .collect();
        surviving.sort();
        let mut expected = vec![
            ("m-1".to_owned(), 2, rev2.vector_id.clone()),
            ("m-1".to_owned(), 3, rev3.vector_id.clone()),
            ("m-2".to_owned(), 1, other.vector_id.clone()),
        ];
        expected.sort();
        assert_eq!(surviving, expected);

        // Invalid inputs rejected.
        assert_eq!(
            index
                .delete_memory_older_than(&namespace, &space, "m-1", 0, &rev2.vector_id)
                .await,
            Err(VectorError::InvalidInput)
        );
        assert_eq!(
            index
                .delete_memory_older_than(&namespace, &space, "m'bad", 2, &rev2.vector_id)
                .await,
            Err(VectorError::InvalidInput)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn r1_03_missing_index_is_ok_but_corrupt_index_propagates_unavailable() {
        let root = temp_root();
        let index = VectorIndex::new(&root);
        let namespace = "a".repeat(64);
        let space = "b".repeat(64);
        let vid = "1".repeat(64);

        // Missing index: all idempotent cleanup/count methods succeed.
        assert_eq!(index.count(&namespace, &space).await, Ok(0));
        assert_eq!(index.delete_memory(&namespace, &space, "m-1").await, Ok(()));
        assert_eq!(index.delete_vector(&namespace, &space, &vid).await, Ok(()));
        assert_eq!(
            index
                .delete_memory_except(&namespace, &space, "m-1", &vid)
                .await,
            Ok(())
        );
        assert_eq!(
            index
                .delete_memory_older_than(&namespace, &space, "m-1", 1, &vid)
                .await,
            Ok(())
        );
        assert_eq!(index.clear(&namespace, &space).await, Ok(()));

        // Corrupt dataset: vectors.lance is a garbage regular file.
        let dir = index.directory(&namespace, &space).expect("space dir");
        std::fs::create_dir_all(&dir).expect("create space dir");
        std::fs::write(dir.join("vectors.lance"), b"corrupt non-dataset")
            .expect("write corrupt dataset");

        assert_eq!(
            index.count(&namespace, &space).await,
            Err(VectorError::Unavailable)
        );
        assert_eq!(
            index.delete_memory(&namespace, &space, "m-1").await,
            Err(VectorError::Unavailable)
        );
        assert_eq!(
            index.delete_vector(&namespace, &space, &vid).await,
            Err(VectorError::Unavailable)
        );
        assert_eq!(
            index
                .delete_memory_except(&namespace, &space, "m-1", &vid)
                .await,
            Err(VectorError::Unavailable)
        );
        assert_eq!(
            index
                .delete_memory_older_than(&namespace, &space, "m-1", 1, &vid)
                .await,
            Err(VectorError::Unavailable)
        );
        assert_eq!(
            index.clear(&namespace, &space).await,
            Err(VectorError::Unavailable)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    fn normalize(vector: &[f32]) -> Vec<f32> {
        let norm = vector.iter().map(|value| value * value).sum::<f32>().sqrt();
        if norm == 0.0 {
            return vector.to_vec();
        }
        vector.iter().map(|value| value / norm).collect()
    }

    /// INF-08. Real local embeddings, stored in LanceDB, retrieved by a
    /// paraphrase query with unrelated distractors. Requires
    /// MVP03A_AI_BASE_URL and AI_INTERNAL_TOKEN in the environment.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "live local embedding worker via vector-index feature"]
    async fn live_embeddings_retrieve_paraphrase_over_distractors() {
        use crate::ai_client::AiWorkerConfig;
        use crate::embedding_client::LocalEmbeddingClient;
        use ma_storage::{EmbeddingIdentity, Normalization};
        use std::time::{Duration, Instant};

        let base = std::env::var("MVP03A_AI_BASE_URL").expect("worker URL");
        let token = std::env::var("AI_INTERNAL_TOKEN").ok();
        let config = AiWorkerConfig::new(base, Duration::from_secs(120), token);
        let client = LocalEmbeddingClient::new(&config, 768).expect("client");
        let identity = EmbeddingIdentity::new(
            "ollama",
            "nomic-embed-text",
            "local",
            768,
            "plain-v1",
            Normalization::L2 { epsilon: 1e-12 },
        )
        .expect("identity");

        let corpus: [(&str, &str); 4] = [
            (
                "rust-routing",
                "Rust HTTP routing and error handling in an API server",
            ),
            (
                "css-layout",
                "Frontend CSS layout and responsive styling for web pages",
            ),
            (
                "pg-migration",
                "PostgreSQL migration and database indexing operations",
            ),
            ("cooking", "How to bake sourdough bread at home"),
        ];
        let texts: Vec<String> = corpus.iter().map(|(_, text)| (*text).to_owned()).collect();
        let started = Instant::now();
        let embedded = client.embed(&texts).await.expect("embed corpus");
        let embed_ms = started.elapsed().as_millis();

        let mut records = Vec::new();
        for (index, (memory, _)) in corpus.iter().enumerate() {
            let digest = identity.input_digest(&texts[index]);
            records.push(VectorRecord {
                vector_id: identity.vector_id(memory, 1, &digest),
                memory: (*memory).to_owned(),
                revision: 1,
                content_hash: digest,
                vector: normalize(&embedded.vectors[index]),
            });
        }
        let root = temp_root();
        let index = VectorIndex::new(&root);
        let namespace = "c".repeat(64);
        let space = identity.space_key();
        index
            .upsert(&namespace, &space, 768, &records)
            .await
            .expect("upsert real vectors");

        let query_started = Instant::now();
        let query = client
            .embed(&["How does the Rust server handle HTTP requests and errors?".to_owned()])
            .await
            .expect("embed query");
        let query_vector = normalize(&query.vectors[0]);
        let search_started = Instant::now();
        let hits = index
            .search(&namespace, &space, 768, &query_vector, 4)
            .await
            .expect("semantic search");
        let search_ms = search_started.elapsed().as_millis();
        eprintln!(
            "live_retrieval embed_ms={embed_ms} query_plus_search_ms={} search_ms={search_ms} hits={}",
            query_started.elapsed().as_millis(),
            hits.len()
        );
        for hit in &hits {
            eprintln!(
                "live_retrieval hit memory={} distance={}",
                hit.memory, hit.distance
            );
        }
        assert_eq!(hits.len(), 4);
        assert_eq!(hits[0].memory, "rust-routing", "paraphrase ranks first");
        assert_ne!(hits[3].memory, "rust-routing");
        let _ = std::fs::remove_dir_all(&root);
    }
}
