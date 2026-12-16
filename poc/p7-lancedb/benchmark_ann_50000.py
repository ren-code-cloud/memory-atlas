#!/usr/bin/env python3
"""P8 LanceDB ANN benchmark at 50,000 synthetic memories (throwaway instrument).

All vectors are SIMULATED. No live embedding model is called and no
production database is touched. Results here say nothing about semantic
quality; they measure LanceDB ANN mechanics (recall vs an exact numpy
baseline, latency, filtering, concurrency, rebuild, reopen) on a seeded
Gaussian cluster dataset.

Dataset (deterministic, seed 42):
  - 200 cluster centers: rng.standard_normal((200, 768)), float32.
  - Row i center: int(sha256(f"mem-{i}#c0")[:8 hex], 16) % 200.
  - Row vector: center + 0.5 * rng.standard_normal(768), L2-normalized.
  - Fields per brief: chunk_id mem-<i>#c0, workspace ws-(i mod 10),
    project proj-(i mod 100), lifecycle archived iff i mod 20 == 19
    (exactly 5%), content_hash = sha256(chunk_id), provider="simulated",
    model="sim-gaussian-v1", dimensions=768.

Queries (also deterministic, documented in results.json):
  - exact/recall set: rng seed 1234, row indices with replacement, row
    vector + 0.1 * gaussian noise, renormalized.
  - latency set: rng seed 777, 50% dataset-derived (same +0.1 noise
    recipe) and 50% pure random gaussian, renormalized, per latency arm.

Usage:
  python benchmark_ann_50000.py --data-dir $HOME/p7-ann-data
  python benchmark_ann_50000.py --data-dir ... --out results.json
  (--out relative resolves inside --data-dir)
"""
import argparse
import gc
import hashlib
import json
import os
import platform
import resource
import subprocess
import sys
import time
import traceback
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path

import numpy as np
import pyarrow as pa

DIM = 768
N_CLUSTERS = 200
SIGMA = 0.5
SEED = 42
QUERY_SEED = 1234
LATENCY_SEED = 777
BATCH = 5000
N_EXACT_QUERIES = 100
FILTER_WS = "ws-3"
FILTER_WHERE = "workspace_id = 'ws-3' AND lifecycle = 'active'"
INDEX_ATTEMPTS = [
    {"label": "config1_ivf_pq_p64_sv16", "num_partitions": 64, "num_sub_vectors": 16},
    {"label": "config2_ivf_pq_p64_sv32", "num_partitions": 64, "num_sub_vectors": 32},
]
NPROBES_HIGH = 16


def log(msg):
    print(f"[{time.strftime('%H:%M:%S')}] {msg}", flush=True)


def maxrss_mb():
    # ru_maxrss is KiB on Linux.
    return round(resource.getrusage(resource.RUSAGE_SELF).ru_maxrss / 1024.0, 1)


def dir_size(path):
    total = 0
    for root, _dirs, files in os.walk(path):
        for f in files:
            try:
                total += os.path.getsize(os.path.join(root, f))
            except OSError:
                pass
    return total


def chunk_id(i):
    return f"mem-{i}#c0"


def normalize_rows(m):
    norms = np.linalg.norm(m, axis=1, keepdims=True)
    norms[norms == 0] = 1.0
    return (m / norms).astype(np.float32)


# --------------------------------------------------------------- dataset ----
def generate_matrix(n):
    rng = np.random.default_rng(SEED)
    centers = rng.standard_normal((N_CLUSTERS, DIM)).astype(np.float32)
    center_ids = np.array(
        [
            int(hashlib.sha256(chunk_id(i).encode()).hexdigest()[:8], 16) % N_CLUSTERS
            for i in range(n)
        ],
        dtype=np.int64,
    )
    matrix = np.empty((n, DIM), dtype=np.float32)
    for start in range(0, n, BATCH):
        end = min(start + BATCH, n)
        noise = (rng.standard_normal((end - start, DIM)) * SIGMA).astype(np.float32)
        matrix[start:end] = normalize_rows(centers[center_ids[start:end]] + noise)
    meta = {
        "chunk_id": [chunk_id(i) for i in range(n)],
        "memory_id": [f"mem-{i}" for i in range(n)],
        "workspace_id": [f"ws-{i % 10}" for i in range(n)],
        "project_id": [f"proj-{i % 100}" for i in range(n)],
        "lifecycle": ["archived" if i % 20 == 19 else "active" for i in range(n)],
        "content_hash": [hashlib.sha256(chunk_id(i).encode()).hexdigest() for i in range(n)],
    }
    return matrix, meta, centers, center_ids


def make_queries(matrix, n):
    rng = np.random.default_rng(QUERY_SEED)
    idx = rng.integers(0, len(matrix), size=n)
    noise = (rng.standard_normal((n, DIM)) * 0.1).astype(np.float32)
    queries = normalize_rows(matrix[idx] + noise)
    return queries, idx


def make_latency_queries(matrix):
    rng = np.random.default_rng(LATENCY_SEED)
    derived_idx = rng.integers(0, len(matrix), size=100)
    noise = (rng.standard_normal((100, DIM)) * 0.1).astype(np.float32)
    derived = normalize_rows(matrix[derived_idx] + noise)
    random_q = normalize_rows(rng.standard_normal((100, DIM)).astype(np.float32))

    def arm(slice_derived, slice_random):
        qs = np.concatenate([derived[slice_derived], random_q[slice_random]], axis=0)
        order = rng.permutation(len(qs))
        return qs[order]

    unfiltered = arm(slice(0, 50), slice(0, 50))
    filtered = arm(slice(50, 100), slice(50, 100))
    return unfiltered, filtered


# ----------------------------------------------------------------- arrow ----
def schema():
    return pa.schema(
        [
            ("chunk_id", pa.string()),
            ("memory_id", pa.string()),
            ("workspace_id", pa.string()),
            ("project_id", pa.string()),
            ("lifecycle", pa.string()),
            ("content_hash", pa.string()),
            ("provider", pa.string()),
            ("model", pa.string()),
            ("dimensions", pa.int32()),
            ("vector", pa.list_(pa.float32(), DIM)),
        ]
    )


def batch_table(matrix, meta, start, end):
    n = end - start
    flat = pa.array(matrix[start:end].ravel(), type=pa.float32())
    vec = pa.FixedSizeListArray.from_arrays(flat, DIM)
    cols = {
        "chunk_id": pa.array(meta["chunk_id"][start:end], type=pa.string()),
        "memory_id": pa.array(meta["memory_id"][start:end], type=pa.string()),
        "workspace_id": pa.array(meta["workspace_id"][start:end], type=pa.string()),
        "project_id": pa.array(meta["project_id"][start:end], type=pa.string()),
        "lifecycle": pa.array(meta["lifecycle"][start:end], type=pa.string()),
        "content_hash": pa.array(meta["content_hash"][start:end], type=pa.string()),
        "provider": pa.array(["simulated"] * n, type=pa.string()),
        "model": pa.array(["sim-gaussian-v1"] * n, type=pa.string()),
        "dimensions": pa.array([DIM] * n, type=pa.int32()),
        "vector": vec,
    }
    tbl = pa.table(cols)
    # FixedSizeListArray matches the fixed-size list schema field either way;
    # cast through the declared schema so add() sees one consistent type.
    try:
        return tbl.cast(schema())
    except Exception:
        return tbl


# ------------------------------------------------------------------ exact ----
def exact_topk(matrix, q, k=10, allowed_idx=None):
    """Cosine top-k by brute force, chunked over rows. q is normalized,
    rows are normalized, so cosine == dot product."""
    if allowed_idx is None:
        allowed_idx = np.arange(len(matrix))
    scores = np.empty(len(allowed_idx), dtype=np.float32)
    for start in range(0, len(allowed_idx), 10000):
        part = allowed_idx[start : start + 10000]
        scores[start : start + len(part)] = matrix[part] @ q
    if len(scores) <= k:
        order = np.argsort(-scores)
    else:
        top = np.argpartition(-scores, k)[:k]
        order = top[np.argsort(-scores[top])]
    return [(int(allowed_idx[j]), float(scores[j])) for j in order[:k]]


# ----------------------------------------------------------------- search ----
def search_ids(table, qvec, limit=10, where=None, nprobes=None, prefilter=None):
    """Returns (ids, nprobes_applied_info). Raises on error; callers count."""
    query = table.search([float(x) for x in qvec])
    info = {"nprobes_requested": nprobes, "nprobes_applied": False}
    if nprobes is not None:
        if hasattr(query, "nprobes"):
            query = query.nprobes(int(nprobes))
            info["nprobes_applied"] = True
        else:
            info["nprobes_error"] = "query builder has no nprobes method"
    if where is not None:
        if prefilter is None:
            query = query.where(where)
        else:
            query = query.where(where, prefilter=prefilter)
    res = query.limit(limit).to_arrow()
    ids = res.column("chunk_id").to_pylist() if res.num_rows else []
    return ids, info, res.num_rows


def recall_at_k(exact_id_sets, retrieved_ids_list):
    recalls = []
    for exact, got in zip(exact_id_sets, retrieved_ids_list):
        recalls.append(len(set(exact) & set(got)) / 10.0 if exact else 0.0)
    return {
        "mean_recall_at_10": round(float(np.mean(recalls)), 4) if recalls else None,
        "min": round(float(np.min(recalls)), 4) if recalls else None,
        "n_queries": len(recalls),
        "per_query": [round(float(r), 2) for r in recalls],
    }


def pct_stats(times_ms, errors, anomalies):
    if not times_ms:
        return {"n": 0, "errors": errors, "anomalies": anomalies}
    arr = np.array(times_ms, dtype=float)
    return {
        "n": int(len(arr)),
        "errors": int(errors),
        "anomalies_wrong_rowcount": int(anomalies),
        "mean_ms": round(float(np.mean(arr)), 3),
        "p50_ms": round(float(np.percentile(arr, 50)), 3),
        "p95_ms": round(float(np.percentile(arr, 95)), 3),
        "max_ms": round(float(np.max(arr)), 3),
        "min_ms": round(float(np.min(arr)), 3),
    }


def err_str(e):
    return f"{type(e).__name__}: {e}"[:400]


# ------------------------------------------------------------------ reopen ----
def probe_reopen(db_dir, queries_npy, out_json):
    import lancedb

    db = lancedb.connect(db_dir)
    table = db.open_table("memories_vec50k")
    queries = np.load(queries_npy)
    top1 = []
    errors = []
    for q in queries:
        try:
            ids, _info, _n = search_ids(table, q, limit=10)
            top1.append(ids[0] if ids else None)
        except Exception as e:  # noqa: BLE001 - recorded verbatim
            errors.append(err_str(e))
            top1.append(None)
    payload = {"count_rows": int(table.count_rows()), "top1": top1, "errors": errors}
    Path(out_json).write_text(json.dumps(payload, indent=1))
    print(json.dumps(payload))
    return 0


# --------------------------------------------------------------------- main ----
def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--data-dir", default=os.environ.get("P8_DATA_DIR") or str(Path.home() / "p7-ann-data"))
    ap.add_argument("--out", default="results.json", help="relative resolves inside --data-dir")
    ap.add_argument("--n-rows", type=int, default=50000)
    ap.add_argument("--probe-reopen", nargs=3, metavar=("DB_DIR", "QUERIES_NPY", "OUT_JSON"),
                    help="internal: reopen probe run as a subprocess")
    args = ap.parse_args(argv)
    if args.probe_reopen:
        return probe_reopen(*args.probe_reopen)

    import lancedb
    import pyarrow

    t_wall_start = time.perf_counter()
    data_dir = Path(args.data_dir)
    data_dir.mkdir(parents=True, exist_ok=True)
    db_dir = data_dir / "lancedb50k"
    out_path = Path(args.out)
    if not out_path.is_absolute():
        out_path = data_dir / out_path

    versions = {
        "python": sys.version.split()[0],
        "platform": platform.platform(),
        "lancedb": getattr(lancedb, "__version__", "unknown"),
        "pyarrow": pyarrow.__version__,
        "numpy": np.__version__,
        "cpu_count": os.cpu_count(),
        "loadavg_start": list(os.getloadavg()) if hasattr(os, "getloadavg") else None,
    }
    try:
        cpu_line = next(
            ln.strip() for ln in Path("/proc/cpuinfo").read_text().splitlines()
            if ln.startswith("model name")
        )
        versions["cpu_model"] = cpu_line.split(":", 1)[1].strip()
    except Exception:
        versions["cpu_model"] = None

    results = {
        "label": "SIMULATED vectors only (seed 42 gaussian clusters). Not semantic quality.",
        "versions": versions,
        "config": {
            "n_rows": args.n_rows, "dim": DIM, "batch": BATCH, "sigma": SIGMA,
            "n_clusters": N_CLUSTERS, "seed": SEED,
            "dataset": "centers=rng42.standard_normal((200,768)) float32; "
                       "center_i=int(sha256(mem-<i>#c0)[:8],16)%200; "
                       "vec=normalize(center+0.5*rng.standard_normal(768))",
            "lifecycle": "archived iff i%20==19 (exactly 5%)",
            "exact_queries": "rng1234 indices with replacement, row+0.1*noise, renormalized",
            "latency_queries": "rng777, 50 derived(+0.1 noise)/50 pure random per arm, shuffled",
            "raw_vector_bytes": args.n_rows * DIM * 4,
        },
        "steps": {},
        "failures": [],
    }
    steps = results["steps"]

    def save():
        # Incremental write: a killed run must not lose completed steps.
        try:
            out_path.write_text(json.dumps(results, indent=1, default=str))
        except Exception:
            pass

    def fail(step, e):
        msg = f"{step}: {err_str(e)}"
        results["failures"].append(msg)
        log(f"FAILURE {msg}")

    # ---- dataset generation ----
    t0 = time.perf_counter()
    try:
        matrix, meta, _centers, _center_ids = generate_matrix(args.n_rows)
        gen_s = time.perf_counter() - t0
    except Exception as e:
        fail("generate", e)
        out_path.write_text(json.dumps(results, indent=1, default=str))
        return 1
    steps["generation"] = {"seconds": round(gen_s, 3), "rss_mb_after": maxrss_mb()}
    save()
    log(f"generated {args.n_rows}x{DIM} matrix in {gen_s:.2f}s rss={maxrss_mb()} MB")

    queries, query_src_idx = make_queries(matrix, N_EXACT_QUERIES)
    lat_unfiltered, lat_filtered = make_latency_queries(matrix)

    # ---- step 2 exact baseline (computed before ingest) ----
    t0 = time.perf_counter()
    exact_ids_by_query = []
    exact_rowidx_by_query = []
    try:
        for qi in range(N_EXACT_QUERIES):
            top = exact_topk(matrix, queries[qi], k=10)
            exact_rowidx_by_query.append([r for r, _s in top])
            exact_ids_by_query.append([meta["chunk_id"][r] for r, _s in top])
        exact_s = time.perf_counter() - t0
    except Exception as e:
        fail("exact_baseline", e)
        exact_s = time.perf_counter() - t0
        exact_ids_by_query = []
    steps["exact_baseline"] = {
        "seconds": round(exact_s, 3), "n_queries": len(exact_ids_by_query),
        "query_source_row_indices": [int(x) for x in query_src_idx],
        "top10_chunk_ids": exact_ids_by_query,
    }
    save()
    log(f"exact baseline {exact_s:.2f}s")

    # ---- step 1 ingestion ----
    import shutil

    if db_dir.exists():
        shutil.rmtree(db_dir)
    db = lancedb.connect(str(db_dir))
    t0 = time.perf_counter()
    ingest_errors = []
    try:
        table = db.create_table("memories_vec50k", schema=schema(), exist_ok=False)
        for start in range(0, args.n_rows, BATCH):
            end = min(start + BATCH, args.n_rows)
            table.add(batch_table(matrix, meta, start, end))
        count_after_ingest = int(table.count_rows())
    except Exception as e:
        fail("ingest", e)
        ingest_errors.append(err_str(e))
        count_after_ingest = None
        table = db.open_table("memories_vec50k") if "memories_vec50k" in db.table_names() else None
    ingest_s = time.perf_counter() - t0
    size_pre_index = dir_size(db_dir)
    table_bytes_pre = dir_size(db_dir / "memories_vec50k.lance") if (db_dir / "memories_vec50k.lance").exists() else None
    steps["ingest"] = {
        "seconds": round(ingest_s, 3),
        "rows_reported": count_after_ingest,
        "rows_expected": args.n_rows,
        "throughput_rows_per_sec": round(args.n_rows / ingest_s, 1) if ingest_s > 0 else None,
        "batch_size": BATCH,
        "db_dir_bytes_pre_index": size_pre_index,
        "table_dir_bytes_pre_index": table_bytes_pre,
        "bytes_per_row_pre_index": round(size_pre_index / args.n_rows, 1) if args.n_rows else None,
        "rss_mb_after_ingest": maxrss_mb(),
        "errors": ingest_errors,
    }
    save()
    log(f"ingest {ingest_s:.2f}s rows={count_after_ingest} size_pre_index={size_pre_index} rss={maxrss_mb()} MB")

    if table is None:
        out_path.write_text(json.dumps(results, indent=1, default=str))
        log(f"results written to {out_path}")
        return 1

    # ---- step 3 brute-force sanity (pre-index) ----
    t0 = time.perf_counter()
    bf_ids, bf_errors = [], []
    for qi in range(N_EXACT_QUERIES):
        try:
            ids, _info, _n = search_ids(table, queries[qi], limit=10)
            bf_ids.append(ids)
        except Exception as e:
            fail(f"brute_force_q{qi}", e)
            bf_errors.append(err_str(e))
            bf_ids.append([])
    steps["brute_force_preindex"] = {
        "seconds": round(time.perf_counter() - t0, 3),
        "recall_at_10": recall_at_k(exact_ids_by_query, bf_ids),
        "errors": bf_errors[:5],
    }
    save()
    log(f"brute-force recall={steps['brute_force_preindex']['recall_at_10']['mean_recall_at_10']}")

    # ---- step 4 ANN index ----
    def try_create_index(tbl, cfg):
        attempts = []
        params = {
            "api": "new: table.create_index('vector', config=IvfPq(distance_type='cosine', ...))",
            "distance_type": "cosine",
            "num_partitions": cfg["num_partitions"],
            "num_sub_vectors": cfg["num_sub_vectors"],
            "table": tbl.name,
        }
        t_index = time.perf_counter()
        try:
            from lancedb.index import IvfPq

            tbl.create_index(
                "vector",
                config=IvfPq(
                    distance_type="cosine",
                    num_partitions=cfg["num_partitions"],
                    num_sub_vectors=cfg["num_sub_vectors"],
                ),
            )
            attempts.append({**params, "ok": True, "seconds": round(time.perf_counter() - t_index, 3)})
            return attempts, round(time.perf_counter() - t_index, 3), params
        except Exception as e:
            attempts.append({**params, "ok": False, "error": err_str(e),
                             "seconds": round(time.perf_counter() - t_index, 3)})
            fail(f"index_{cfg['label']}_newapi", e)
        # legacy fallback, recorded honestly
        params2 = {**params, "api": "legacy: table.create_index(metric='cosine', num_partitions=..., num_sub_vectors=...)"}
        t_index = time.perf_counter()
        try:
            tbl.create_index(
                metric="cosine",
                num_partitions=cfg["num_partitions"],
                num_sub_vectors=cfg["num_sub_vectors"],
                vector_column_name="vector",
            )
            attempts.append({**params2, "ok": True, "seconds": round(time.perf_counter() - t_index, 3)})
            return attempts, round(time.perf_counter() - t_index, 3), params2
        except Exception as e:
            attempts.append({**params2, "ok": False, "error": err_str(e),
                             "seconds": round(time.perf_counter() - t_index, 3)})
            fail(f"index_{cfg['label']}_legacy", e)
            return attempts, round(time.perf_counter() - t_index, 3), params2

    def ann_recall(tbl, n_queries=100, nprobes=None, where=None, exact_sets=None):
        got, errors, infos = [], [], []
        for qi in range(n_queries):
            try:
                ids, info, _n = search_ids(tbl, queries[qi], limit=10, where=where, nprobes=nprobes)
                got.append(ids)
                infos.append(info)
            except Exception as e:
                fail(f"ann_recall_q{qi}_np{nprobes}", e)
                errors.append(err_str(e))
                got.append([])
                infos.append({})
        rec = recall_at_k(exact_sets if exact_sets is not None else exact_ids_by_query[:n_queries], got)
        return rec, got, errors, infos

    index_attempts_all = []
    active_cfg = INDEX_ATTEMPTS[0]
    active_params = None
    attempts, idx_s, params = try_create_index(table, active_cfg)
    index_attempts_all.extend(attempts)
    active_params = params
    index_ok = any(a["ok"] for a in attempts)
    size_after_index = dir_size(db_dir)
    steps["index_config1"] = {
        "attempts": attempts, "seconds": round(idx_s, 3), "index_ok": index_ok,
        "db_dir_bytes_after_index": size_after_index,
        "bytes_per_row_after_index": round(size_after_index / args.n_rows, 1) if args.n_rows else None,
    }
    save()
    log(f"index config1 ok={index_ok} in {idx_s:.2f}s")

    # ---- step 5 ANN recall, two nprobes settings ----
    recall_blocks = {}
    pre_close_top1 = [None] * N_EXACT_QUERIES
    if index_ok:
        rec_default, got_default, err_default, info_default = ann_recall(table)
        pre_close_top1 = [g[0] if g else None for g in got_default]
        recall_blocks["default_nprobes"] = {
            "recall": rec_default, "errors": err_default[:5],
            "nprobes_info_sample": info_default[0] if info_default else None,
            "top10_chunk_ids": got_default,
        }
        rec_high, got_high, err_high, info_high = ann_recall(table, nprobes=NPROBES_HIGH)
        recall_blocks["nprobes_16"] = {
            "recall": rec_high, "errors": err_high[:5],
            "nprobes_info_sample": info_high[0] if info_high else None,
        }
        log(f"ANN recall default={rec_default['mean_recall_at_10']} nprobes16={rec_high['mean_recall_at_10']}")

        # ONE parameter adjustment if recall is poor at default nprobes.
        if rec_default["mean_recall_at_10"] is not None and rec_default["mean_recall_at_10"] < 0.8:
            cfg2 = INDEX_ATTEMPTS[1]
            log("recall < 0.8 at default nprobes: trying one adjustment (num_sub_vectors=32)")
            attempts2, idx2_s, params2 = try_create_index(table, cfg2)
            index_attempts_all.extend(attempts2)
            if any(a["ok"] for a in attempts2):
                active_cfg = cfg2
                active_params = params2
                rec2_default, got2, err2, info2 = ann_recall(table)
                pre_close_top1 = [g[0] if g else None for g in got2]
                rec2_high, _g, err2h, _i = ann_recall(table, nprobes=NPROBES_HIGH)
                recall_blocks["config2_default_nprobes"] = {
                    "recall": rec2_default, "errors": err2[:5],
                    "nprobes_info_sample": info2[0] if info2 else None,
                    "top10_chunk_ids": got2,
                }
                recall_blocks["config2_nprobes_16"] = {"recall": rec2_high, "errors": err2h[:5]}
                steps["index_config2"] = {
                    "attempts": attempts2, "seconds": round(idx2_s, 3),
                    "db_dir_bytes_after_index2": dir_size(db_dir),
                }
                log(f"config2 recall default={rec2_default['mean_recall_at_10']} nprobes16={rec2_high['mean_recall_at_10']}")
            else:
                steps["index_config2"] = {"attempts": attempts2, "seconds": round(idx2_s, 3)}
    steps["ann_recall"] = recall_blocks
    steps["active_index"] = {"config": active_cfg, "params": active_params,
                             "index_ok": index_ok, "all_attempts": index_attempts_all}
    save()

    # ---- step 6 latency (on the active index; state which) ----
    def latency_arm(qs, where):
        for q in qs[:3]:
            try:
                search_ids(table, q, limit=10, where=where)
            except Exception:
                pass
        times, errors, anomalies = [], 0, 0
        for q in qs:
            t0 = time.perf_counter()
            try:
                _ids, _info, nrows = search_ids(table, q, limit=10, where=where)
                if nrows != 10:
                    anomalies += 1
            except Exception as e:
                errors += 1
                if errors <= 5:
                    fail("latency", e)
            times.append((time.perf_counter() - t0) * 1000)
        return pct_stats(times, errors, anomalies)

    steps["latency"] = {
        "loadavg_at_start": list(os.getloadavg()) if hasattr(os, "getloadavg") else None,
        "active_config": active_cfg["label"],
        "note": "100 calls per arm, 3 warmup untimed per arm excluded; "
                "50 derived + 50 pure-random queries per arm (rng777, shuffled)",
        "unfiltered_100": latency_arm(lat_unfiltered, None) if index_ok else {"skipped": "index failed"},
        "filtered_100": latency_arm(lat_filtered, FILTER_WHERE) if index_ok else {"skipped": "index failed"},
    }
    save()
    log(f"latency unfiltered={steps['latency']['unfiltered_100']} filtered={steps['latency']['filtered_100']}")

    # ---- step 7 filtered recall (20 queries, ws-3 + active) ----
    filt_block = {"where": FILTER_WHERE, "n_queries": 20}
    try:
        allowed = np.array(
            [i for i in range(args.n_rows)
             if meta["workspace_id"][i] == FILTER_WS and meta["lifecycle"][i] == "active"],
            dtype=np.int64,
        )
        filt_block["eligible_rows"] = int(len(allowed))
        exact_filt = []
        for qi in range(20):
            top = exact_topk(matrix, queries[qi], k=10, allowed_idx=allowed)
            exact_filt.append([meta["chunk_id"][r] for r, _s in top])
        filt_block["exact_top10"] = exact_filt
        if index_ok:
            got_f, errs_f = [], []
            for qi in range(20):
                try:
                    ids, _info, _n = search_ids(table, queries[qi], limit=10, where=FILTER_WHERE)
                    got_f.append(ids)
                except Exception as e:
                    fail(f"filtered_recall_q{qi}", e)
                    errs_f.append(err_str(e))
                    got_f.append([])
            filt_block["ann_default"] = {"recall": recall_at_k(exact_filt, got_f), "errors": errs_f[:5],
                                         "top10_chunk_ids": got_f}
            # extra, cheap: prefilter variant if the API accepts it
            try:
                got_p, errs_p = [], []
                for qi in range(20):
                    ids, _info, _n = search_ids(table, queries[qi], limit=10,
                                                where=FILTER_WHERE, prefilter=True)
                    got_p.append(ids)
                filt_block["ann_prefilter_true"] = {"recall": recall_at_k(exact_filt, got_p),
                                                    "errors": errs_p[:5]}
            except Exception as e:
                filt_block["ann_prefilter_true"] = {"error": err_str(e)}
                fail("filtered_prefilter", e)
    except Exception as e:
        fail("filtered_recall", e)
        filt_block["fatal"] = err_str(e)
    steps["filtered_recall"] = filt_block
    save()
    log(f"filtered recall default={filt_block.get('ann_default', {}).get('recall', {}).get('mean_recall_at_10')}")

    steps["rss_mb_after_searches"] = maxrss_mb()

    # ---- step 8 concurrency: 8 threads x 25 searches ----
    conc = {"threads": 8, "per_thread": 25, "errors": [], "n_ok": 0}
    if index_ok:
        probe_q = queries[0]

        def worker(tid):
            oks, errs, rowcounts = 0, [], []
            for j in range(25):
                q = queries[(tid * 25 + j) % N_EXACT_QUERIES]
                try:
                    ids, _info, nrows = search_ids(table, q, limit=10)
                    rowcounts.append(nrows)
                    oks += 1
                except Exception as e:
                    errs.append(f"thread{tid}_iter{j}: {err_str(e)}")
            return oks, errs, rowcounts

        t0 = time.perf_counter()
        with ThreadPoolExecutor(max_workers=8) as ex:
            futs = [ex.submit(worker, t) for t in range(8)]
            all_rowcounts = []
            for fut in as_completed(futs):
                try:
                    oks, errs, rc = fut.result()
                    conc["n_ok"] += oks
                    conc["errors"].extend(errs)
                    all_rowcounts.extend(rc)
                except Exception as e:
                    conc["errors"].append(f"future: {err_str(e)}")
        conc["seconds"] = round(time.perf_counter() - t0, 3)
        conc["rowcount_distribution"] = {str(k): all_rowcounts.count(k) for k in sorted(set(all_rowcounts))}
        # consistency spot check: probe query serial vs 8 concurrent repeats
        try:
            serial_ids, _i, _n = search_ids(table, probe_q, limit=10)
            def probe_once(_):
                ids, _i2, _n2 = search_ids(table, probe_q, limit=10)
                return ids
            with ThreadPoolExecutor(max_workers=8) as ex:
                concurrent = list(ex.map(probe_once, range(8)))
            conc["consistency_probe"] = {
                "serial_top10": serial_ids,
                "all_8_concurrent_match_serial": all(c == serial_ids for c in concurrent),
            }
        except Exception as e:
            conc["consistency_probe"] = {"error": err_str(e)}
            fail("concurrency_probe", e)
    else:
        conc["skipped"] = "index failed"
    conc["errors"] = conc["errors"][:20]
    steps["concurrency"] = conc
    steps["loadavg_at_concurrency"] = list(os.getloadavg()) if hasattr(os, "getloadavg") else None
    save()
    log(f"concurrency ok={conc.get('n_ok')} errors={len(conc.get('errors', []))} in {conc.get('seconds')}s")

    # sizes before rebuild (step 11 first two points already captured)
    size_after_index_total = steps["index_config1"]["db_dir_bytes_after_index"]

    # ---- step 9 reopen in a subprocess ----
    reopen_block = {"note": "fresh subprocess, same script --probe-reopen mode"}
    try:
        q5_path = data_dir / "reopen_queries.npy"
        np.save(q5_path, queries[:5])
        probe_out = data_dir / "reopen_probe.json"
        t0 = time.perf_counter()
        proc = subprocess.run(
            [sys.executable, str(Path(__file__).resolve()), "--probe-reopen",
             str(db_dir), str(q5_path), str(probe_out)],
            capture_output=True, text=True, timeout=600,
        )
        reopen_block["seconds"] = round(time.perf_counter() - t0, 3)
        reopen_block["returncode"] = proc.returncode
        reopen_block["stdout_tail"] = proc.stdout.strip()[-500:]
        reopen_block["stderr_tail"] = proc.stderr.strip()[-1000:]
        if probe_out.exists():
            payload = json.loads(probe_out.read_text())
            reopen_block["count_rows"] = payload.get("count_rows")
            reopen_block["errors"] = payload.get("errors")
            reopen_block["top1_subprocess"] = payload.get("top1")
            reopen_block["top1_pre_close"] = pre_close_top1[:5]
            reopen_block["top1_match_count_of_5"] = sum(
                1 for a, b in zip(payload.get("top1", []), pre_close_top1[:5]) if a == b
            )
    except Exception as e:
        fail("reopen", e)
        reopen_block["error"] = err_str(e)
        reopen_block["traceback"] = traceback.format_exc()[-1000:]
    steps["reopen"] = reopen_block
    save()
    log(f"reopen match={reopen_block.get('top1_match_count_of_5')}/5 count={reopen_block.get('count_rows')}")

    # ---- step 10 rebuild: second table from the in-memory matrix ----
    rebuild = {"method": "re-insert from in-memory numpy matrix in batches of 5000 "
                         "(NOT regeneration from seed), then same active index config",
               "active_config": active_cfg["label"]}
    t_rebuild = time.perf_counter()
    t_insert = time.perf_counter()
    rebuilt_table = None
    try:
        rebuilt_table = db.create_table("memories_vec50k_rebuilt", schema=schema(), exist_ok=False)
        for start in range(0, args.n_rows, BATCH):
            end = min(start + BATCH, args.n_rows)
            rebuilt_table.add(batch_table(matrix, meta, start, end))
        rebuild["insert_seconds"] = round(time.perf_counter() - t_insert, 3)
        rebuild["rows_reported"] = int(rebuilt_table.count_rows())
    except Exception as e:
        fail("rebuild_insert", e)
        rebuild["insert_error"] = err_str(e)
    size_rebuilt_preindex = dir_size(db_dir)
    rebuild["db_dir_bytes_after_rebuild_insert"] = size_rebuilt_preindex
    if rebuilt_table is not None:
        attempts_rb, idx_rb_s, _p = try_create_index(rebuilt_table, active_cfg)
        rebuild["index_attempts"] = attempts_rb
        rebuild["index_seconds"] = round(idx_rb_s, 3)
        if any(a["ok"] for a in attempts_rb):
            rec_rb, got_rb, err_rb, _info = ann_recall(rebuilt_table, n_queries=20)
            rebuild["recall_at_10_20q"] = rec_rb
            rebuild["errors"] = err_rb[:5]
    rebuild["total_seconds_insert_plus_index"] = round(time.perf_counter() - t_rebuild, 3)
    rebuild["db_dir_bytes_after_rebuild"] = dir_size(db_dir)
    rebuilt_dir = db_dir / "memories_vec50k_rebuilt.lance"
    rebuild["table_dir_bytes_after_rebuild"] = dir_size(rebuilt_dir) if rebuilt_dir.exists() else None
    steps["rebuild"] = rebuild
    save()
    log(f"rebuild total={rebuild['total_seconds_insert_plus_index']}s recall20="
        f"{rebuild.get('recall_at_10_20q', {}).get('mean_recall_at_10')}")

    # ---- step 11 sizes summary ----
    steps["sizes"] = {
        "raw_vector_bytes_theoretical": args.n_rows * DIM * 4,
        "after_insert_pre_index_db_bytes": size_pre_index,
        "after_index_db_bytes": size_after_index_total,
        "after_rebuild_db_bytes": rebuild["db_dir_bytes_after_rebuild"],
        "after_rebuild_table_bytes": rebuild["table_dir_bytes_after_rebuild"],
        "bytes_per_row_after_insert": round(size_pre_index / args.n_rows, 1),
        "bytes_per_row_after_index": round(size_after_index_total / args.n_rows, 1),
        "bytes_per_row_after_rebuild_total_dir": round(rebuild["db_dir_bytes_after_rebuild"] / args.n_rows, 1),
        "arithmetic": "bytes/row = db_dir_bytes / n_rows; raw vectors alone = 768*4 = 3072 B/row",
    }

    # ---- step 12 memory summary ----
    results["memory"] = {
        "unit": "process peak RSS (ru_maxrss), MB, Linux KiB/1024",
        "after_generation_mb": steps["generation"]["rss_mb_after"],
        "after_ingest_mb": steps["ingest"]["rss_mb_after_ingest"],
        "after_searches_mb": steps.get("rss_mb_after_searches"),
        "at_end_mb": maxrss_mb(),
    }
    results["versions"]["loadavg_end"] = list(os.getloadavg()) if hasattr(os, "getloadavg") else None
    results["wall_seconds_total"] = round(time.perf_counter() - t_wall_start, 3)

    out_path.write_text(json.dumps(results, indent=1, default=str))
    log(f"results written to {out_path}")
    log(f"failures recorded: {len(results['failures'])}")
    for f in results["failures"][:20]:
        log(f"  FAILURE {f}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
