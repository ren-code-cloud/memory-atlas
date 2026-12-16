"""P8 follow-up. HNSW recall check on the 50k simulated dataset.

Reuses benchmark_ann_50000 generation and exact baseline so queries and
exact top-10 sets match the IVF_PQ run. Simulated vectors only.
"""
import json
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import benchmark_ann_50000 as B  # noqa: E402
import lancedb  # noqa: E402
import numpy as np  # noqa: E402

DATA_DIR = Path.home() / "p7-ann-data"
DB_DIR = DATA_DIR / "lancedb50k"
TABLE = "memories_vec50k"


def main():
    out = {"label": "SIMULATED vectors only. HNSW follow-up to IVF_PQ recall failure."}
    matrix = B.generate_matrix(50000)[0]
    queries, _src = B.make_queries(matrix, B.N_EXACT_QUERIES)
    exact_sets = [
        {B.chunk_id(int(i)) for i, _s in B.exact_topk(matrix, queries[qi], k=10)}
        for qi in range(len(queries))
    ]
    out["exact_computed"] = len(exact_sets)

    db = lancedb.connect(str(DB_DIR))
    table = db.open_table(TABLE)
    out["rows"] = table.count_rows()
    print("rows", out["rows"], "indices_before", table.list_indices(), flush=True)

    import lancedb.index as li

    out["index_module"] = [n for n in dir(li) if not n.startswith("_")]
    print("index_module", out["index_module"], flush=True)

    hnsw_cls = getattr(li, "HnswFlat", None)
    if hnsw_cls is None:
        out["error"] = "no HnswFlat class found in lancedb.index"
        print(json.dumps(out, indent=1))
        return 1
    out["index_class"] = hnsw_cls.__name__

    import inspect

    sig = inspect.signature(hnsw_cls)
    out["hnsw_signature"] = str(sig)
    print("hnsw signature", sig, flush=True)
    wanted = {
        "distance_type": "cosine",
        "metric_type": "cosine",
        "M": 16,
        "ef_construction": 128,
        "num_elements": 50000,
    }
    kwargs = {k: v for k, v in wanted.items() if k in sig.parameters}
    try:
        config = hnsw_cls(**kwargs)
        desc = f"HnswFlat {kwargs}"
    except TypeError as exc:
        out["error"] = f"config construction failed kwargs={kwargs}: {exc}"
        print(json.dumps(out, indent=1))
        return 1
    out["config"] = desc

    t0 = time.perf_counter()
    table.create_index("vector", config=config, replace=True)
    create_s = time.perf_counter() - t0
    out["index_create_seconds"] = round(create_s, 3)
    out["indices_after"] = str(table.list_indices())
    print("index created", create_s, flush=True)

    def recall_for(nprobes):
        vals = []
        for qi in range(len(queries)):
            got = set(B.search_ids(table, queries[qi], limit=10, nprobes=nprobes)[0])
            vals.append(len(got & exact_sets[qi]) / 10.0)
        return round(float(np.mean(vals)), 4), round(float(np.min(vals)), 4)

    t0 = time.perf_counter()
    r_default, rmin_default = recall_for(None)
    out["recall_default_r"] = r_default
    out["recall_default_min"] = rmin_default
    print("recall default", r_default, "min", rmin_default, flush=True)

    try:
        r16, rmin16 = recall_for(16)
        out["recall_nprobes16"] = r16
        out["recall_nprobes16_min"] = rmin16
        print("recall nprobes=16", r16, "min", rmin16, flush=True)
    except Exception as exc:  # nprobes may not apply to HNSW
        out["nprobes16_error"] = f"{type(exc).__name__}: {exc}"

    # Latency, 100 calls unfiltered limit 10.
    times = []
    for qi in range(100):
        q = queries[qi % len(queries)]
        t0 = time.perf_counter()
        _ids, _info, _n = B.search_ids(table, q, limit=10)
        times.append((time.perf_counter() - t0) * 1000.0)
    times = sorted(times)
    out["latency_ms"] = {
        "mean": round(float(np.mean(times)), 3),
        "p50": round(times[len(times) // 2], 3),
        "p95": round(times[int(len(times) * 0.95)], 3),
        "max": round(times[-1], 3),
        "n": len(times),
    }
    print("latency", out["latency_ms"], flush=True)
    print(json.dumps(out, indent=1))
    (DATA_DIR / "hnsw_followup.json").write_text(json.dumps(out, indent=1))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
