#!/usr/bin/env python3
"""P7 Workstream D: LanceDB proof of concept on synthetic data (throwaway).

Decision this POC exists to settle: is LanceDB viable as the derived vector
index for memory-atlas, and what breaks? Speed over polish in this file.
Rigor is in the measurements. Synthetic content only. No production DB.

Run modes:
  poc_lancedb.py --export-texts PATH   write every text that needs a live
                                       embedding, for embed_live.ps1
  poc_lancedb.py                       run checks 1-16, write results.json

Embedding resolution order for live vectors:
  1. live Ollama HTTP from this process (OLLAMA_BASE_URL, default
     http://localhost:11434), /api/embed with nomic-embed-text prefixes
  2. vectors JSON file (POC_VECTORS_JSON or $POC_DATA_DIR/live_vectors.json),
     produced by embed_live.ps1 on the Windows side
  3. unavailable -> live-dependent checks are BLOCKED, never silently simulated
The 500-doc timing set uses deterministic simulated vectors, labeled as such.
"""
import argparse
import hashlib
import json
import os
import platform
import shutil
import subprocess
import sys
import time
import traceback
from pathlib import Path

import numpy as np
import pyarrow as pa

MODEL = os.environ.get("POC_MODEL", "nomic-embed-text")
PROVIDER = "ollama"
OLLAMA_BASE_URL = os.environ.get("OLLAMA_BASE_URL", "http://localhost:11434")
DEFAULT_DIM = 768

# ---------------------------------------------------------------- corpus ----
# 24 hand-written synthetic documents. mem-007 is the paraphrase target.
_TOPICS = [
    ("Morning pages routine", "I write three pages by hand before checking my phone. The good mornings start with coffee on the porch and no news until the ink dries.", "ws-a", "proj-alpha", "active"),
    ("Bike chain squeak fix", "The chain on the commuter bike squeaks under load._degreaser and a rag fixed half of it; the rest was a stiff link near the rear cog.", "ws-a", "proj-beta", "active"),
    ("Postgres vacuum tuning", "Autovacuum was too timid on the events table. Raising scale factor thresholds cut bloat on the staging cluster without locking writers.", "ws-b", "proj-gamma", "active"),
    ("Sourdough starter feeding schedule", "Feed the starter equal parts flour and water every twelve hours at room temperature. Discard half before each feeding so the culture stays vigorous and ready to leaven bread.", "ws-a", "proj-alpha", "active"),
    ("Reading list for winter", "Books to finish before spring: a history of cartography, two novels in translation, and the essay collection about lighthouses that everyone keeps recommending.", "ws-b", "proj-beta", "draft"),
    ("Standing desk ergonomics", "Monitor top edge at eye level, elbows at ninety degrees, feet flat. The anti-fatigue mat helps more than the price suggested it would.", "ws-a", "proj-beta", "archived"),
    ("Webhook retry policy", "Retry failed webhooks with exponential backoff plus jitter, dead-letter after five attempts, and alert on the dead-letter queue depth rather than individual failures.", "ws-b", "proj-gamma", "active"),
    ("Garden irrigation plan", "Drip lines for the tomato beds twice a week, deep soak for the orchard monthly. Mulch kept soil moisture even through the August heat wave.", "ws-a", "proj-alpha", "active"),
    ("Mechanical keyboard notes", "Sixty-five percent layout, tactile switches, PBT keycaps. The spacebar ping was fixed with a band-aid mod and lubing the stabilizers.", "ws-b", "proj-beta", "draft"),
    ("Meeting notes: launch review", "Launch review agreed to ship behind a feature flag, watch error budgets for two weeks, and keep the rollback runbook on the first page of the wiki.", "ws-b", "proj-gamma", "active"),
    ("Trail running routes", "The river loop is twelve kilometres with one steep climb at kilometre eight. Sunrise runs are cooler and the deer are active near the water.", "ws-a", "proj-alpha", "draft"),
    ("Backup verification drill", "Quarterly restore drill: pull last night's snapshot into an isolated namespace, run the smoke queries, and record the elapsed restore time in the log.", "ws-b", "proj-gamma", "active"),
    ("Film camera lens care", "Blew dust out of the 50mm with a rocket blower, wiped the rear element with lens tissue, and stored the body with silica gel through the humid weeks.", "ws-a", "proj-beta", "archived"),
    ("Sourdough crumb troubleshooting", "A gummy crumb usually means underproofing or cutting the loaf while it is still hot. Let the bread cool on a rack for at least two hours before slicing.", "ws-a", "proj-alpha", "draft"),
    ("CI cache invalidation", "The build cache keyed on the lockfile hash only, so tool version bumps silently reused stale artifacts. Include the toolchain version in the key now.", "ws-b", "proj-gamma", "active"),
    ("Herb garden layout", "Basil by the kitchen door where it gets afternoon sun, mint contained in a buried pot because it spreads everywhere, rosemary on the dry south edge.", "ws-a", "proj-alpha", "active"),
    ("Photography walk prompts", "One lens, one neighbourhood, hunt for repeating patterns and reflections. Print contact sheets monthly and circle the frames worth keeping.", "ws-b", "proj-beta", "draft"),
    ("Database migration checklist", "Expand contract pattern: add nullable column, backfill in batches, add constraint, deploy readers, then drop the old column in a later release.", "ws-b", "proj-gamma", "draft"),
    ("Winter bike commuting", "Studded tyres from November, bar mitts below freezing, and a dynamo light that does not care whether the battery died. The route over the bridge is the windy part.", "ws-a", "proj-beta", "active"),
    ("Knitting pattern notes", "Two by two rib for the cuff, increase twelve stitches before the lace section. Gauge swatch washed and blocked measured spot on at twenty-two stitches.", "ws-b", "proj-alpha", "archived"),
    ("Incident postmortem template", "Timeline first, then impact, then what the graphs told us before customers did. Action items get owners and dates or they quietly evaporate.", "ws-b", "proj-gamma", "active"),
    ("Public library card", "Renewed the library card and put holds on the cartography history and the lighthouses essays. Pickup shelf is near the front desk on the ground floor.", "ws-a", "proj-beta", "draft"),
    ("Espresso dial-in log", "Eighteen grams in, forty grams out in twenty-eight seconds. Grind one notch finer when the shot runs under twenty-five, coarser when it chokes past thirty-five.", "ws-a", "proj-alpha", "active"),
    ("Release notes drafting", "Write release notes for non-engineers first: what changed, what stopped breaking, what needs a restart. Engineering details go in the linked changelog.", "ws-b", "proj-gamma", "draft"),
]
PARAPHRASE_TARGET_ID = "mem-004"
PARAPHRASE_QUERY = "How often should I feed my sourdough starter to keep it active and ready for baking?"
MODIFIED_TARGET_ID = "mem-003"
MODIFIED_BODY_SUFFIX = " Update from the reviewer: the clinic also confirmed the Tuesday slot works for the whole team."
NEW_DOC = {
    "memory_id": "mem-025", "workspace_id": "ws-a", "project_id": "proj-alpha",
    "lifecycle": "active", "title": "Kayak launch spots",
    "body": "The north ramp is free before eight in the morning and the current is gentle there. Bring a dry bag for the phone and check the wind forecast before the crossing.",
}
NEW_DOC["chunk_id"] = NEW_DOC["memory_id"] + "#c0"
NEW_DOC["content_hash"] = hashlib.sha256(NEW_DOC["body"].encode()).hexdigest()
NEW_DOC["file_ref"] = f"memories/{NEW_DOC['memory_id']}.md"


def make_corpus():
    docs = []
    for i, (title, body, ws, proj, life) in enumerate(_TOPICS, start=1):
        mid = f"mem-{i:03d}"
        docs.append({
            "memory_id": mid, "chunk_id": mid + "#c0", "workspace_id": ws,
            "project_id": proj, "lifecycle": life, "title": title, "body": body,
            "content_hash": hashlib.sha256(body.encode()).hexdigest(),
            "file_ref": f"memories/{mid}.md",
        })
    return docs


def doc_text(d):
    return f"{d['title']}: {d['body']}"


def sha_text(text):
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def prefixed(text, kind):
    return ("search_document: " if kind == "doc" else "search_query: ") + text


def all_live_texts():
    """Every (kind, text) that ever needs a live embedding in this POC."""
    docs = make_corpus()
    out = [("doc", doc_text(d)) for d in docs]
    out.append(("query", PARAPHRASE_QUERY))
    mod = next(d for d in docs if d["memory_id"] == MODIFIED_TARGET_ID)
    out.append(("doc", f"{mod['title']}: {mod['body']}{MODIFIED_BODY_SUFFIX}"))
    out.append(("doc", doc_text(NEW_DOC)))
    return out


def export_texts(path):
    entries, seen = [], set()
    for kind, text in all_live_texts():
        p = prefixed(text, kind)
        k = sha_text(p)
        if k in seen:
            continue
        seen.add(k)
        entries.append({"key": k, "text": p, "kind": kind})
    Path(path).parent.mkdir(parents=True, exist_ok=True)
    Path(path).write_text(json.dumps({"entries": entries}, indent=1))
    print(f"exported {len(entries)} texts to {path}")
    return entries


# -------------------------------------------------------------- embeddings ----
def simulated_vector(text, dim):
    seed = int(sha_text(text)[:16], 16) % (2**32)
    rng = np.random.default_rng(seed)
    v = rng.standard_normal(dim).astype(np.float32)
    n = float(np.linalg.norm(v))
    return (v / n if n else v).tolist()


class SimulatedEmbedder:
    def __init__(self, dim=DEFAULT_DIM):
        self.dim = dim
        self.mode = "simulated"

    def embed(self, text, kind="doc"):
        return simulated_vector(prefixed(text, kind), self.dim)


class LiveEmbedder:
    """Live Ollama first, vectors-file fallback. mode reports what worked."""

    def __init__(self, vectors_path=None):
        self.mode = None
        self.vectors = {}
        self._probe_live()
        if self.mode is None and vectors_path and Path(vectors_path).exists():
            try:
                # utf-8-sig: PowerShell Set-Content -Encoding utf8 emits a BOM
                data = json.loads(Path(vectors_path).read_text(encoding="utf-8-sig"))
                self.vectors = data.get("vectors", {})
            except Exception:
                self.vectors = {}
            if self.vectors:
                self.mode = "live-vectors-file"
        if self.mode is None:
            self.mode = "unavailable"

    def _probe_live(self):
        try:
            import httpx
            r = httpx.post(f"{OLLAMA_BASE_URL}/api/embed",
                           json={"model": MODEL, "input": "probe"},
                           timeout=4.0)
            if r.status_code == 200:
                self.mode = "live-http"
                self.dim = len(r.json()["embeddings"][0])
        except Exception:
            self.mode = None

    def embed(self, text, kind="doc"):
        p = prefixed(text, kind)
        if self.mode == "live-http":
            import httpx
            r = httpx.post(f"{OLLAMA_BASE_URL}/api/embed",
                           json={"model": MODEL, "input": p}, timeout=60.0)
            r.raise_for_status()
            v = r.json()["embeddings"][0]
            self.dim = len(v)
            return [float(x) for x in v]
        if self.mode == "live-vectors-file":
            v = self.vectors.get(sha_text(p))
            if v is None:
                raise KeyError(f"no live vector for text starting {p[:60]!r}")
            return [float(x) for x in v]
        raise RuntimeError("live embeddings unavailable (no WSL HTTP, no vectors file)")


def get_dim(embedder):
    return getattr(embedder, "dim", None) or DEFAULT_DIM


# ------------------------------------------------------------------ schema ----
def make_schema(dim):
    return pa.schema([
        ("chunk_id", pa.string()),
        ("memory_id", pa.string()),
        ("workspace_id", pa.string()),
        ("project_id", pa.string()),
        ("lifecycle", pa.string()),
        ("content_hash", pa.string()),
        ("file_ref", pa.string()),
        ("provider", pa.string()),
        ("model", pa.string()),
        ("dimensions", pa.int32()),
        ("vector", pa.list_(pa.float32(), dim)),
    ])


def rows_to_arrow(rows, dim):
    cols = {name: [r[name] for r in rows] for name in
            ["chunk_id", "memory_id", "workspace_id", "project_id", "lifecycle",
             "content_hash", "file_ref", "provider", "model", "dimensions"]}
    cols["vector"] = [list(map(float, r["vector"])) for r in rows]
    return pa.table(cols, schema=make_schema(dim))


def make_row(doc, vector, model=MODEL, provider=PROVIDER):
    return {
        "chunk_id": doc["chunk_id"], "memory_id": doc["memory_id"],
        "workspace_id": doc["workspace_id"], "project_id": doc["project_id"],
        "lifecycle": doc["lifecycle"], "content_hash": doc["content_hash"],
        "file_ref": doc["file_ref"], "provider": provider, "model": model,
        "dimensions": len(vector), "vector": vector,
    }


def scan_all(table):
    return table.to_arrow()


def rows_where(table, where_sql):
    """Filtered readback without a vector: to_arrow + pyarrow compute filter.
    (lancedb 0.42.1 has no scanner; search().where() needs a query vector.)"""
    import pyarrow.compute as pc
    tbl = table.to_arrow()
    col, _, val = where_sql.partition("=")
    col, val = col.strip(), val.strip().strip("'")
    return tbl.filter(pc.equal(tbl.column(col), val))


def search_ids(table, vector, limit=5, where=None):
    q = table.search([float(x) for x in vector])
    if where:
        q = q.where(where)
    res = q.limit(limit).to_arrow()
    dists = res.column("_distance").to_pylist() if "_distance" in res.column_names else [None] * res.num_rows
    return list(zip(res.column("chunk_id").to_pylist(), dists))


# ------------------------------------------------------------- md rebuild ----
def parse_md(path):
    text = Path(path).read_text(encoding="utf-8")
    parts = text.split("---\n", 2)
    fm, body = {}, parts[2] if len(parts) >= 3 else text
    for line in parts[1].splitlines() if len(parts) >= 3 else []:
        if ":" in line:
            k, v = line.split(":", 1)
            fm[k.strip()] = v.strip()
    return fm, body.strip()


def write_md_files(docs, md_dir):
    md_dir = Path(md_dir)
    md_dir.mkdir(parents=True, exist_ok=True)
    for d in docs:
        content = (
            "---\n"
            f"id: {d['memory_id']}\nworkspace: {d['workspace_id']}\n"
            f"project: {d['project_id']}\nlifecycle: {d['lifecycle']}\n"
            f"content_hash: {d['content_hash']}\n---\n"
            f"# {d['title']}\n\n{d['body']}\n"
        )
        (md_dir / f"{d['memory_id']}.md").write_text(content, encoding="utf-8")


def read_md_files(md_dir):
    out = {}
    for p in sorted(Path(md_dir).glob("*.md")):
        fm, body = parse_md(p)
        title_line = next((ln[2:].strip() for ln in body.splitlines() if ln.startswith("# ")), "")
        out[fm["id"]] = {
            "memory_id": fm["id"], "chunk_id": fm["id"] + "#c0",
            "workspace_id": fm.get("workspace", ""), "project_id": fm.get("project", ""),
            "lifecycle": fm.get("lifecycle", "active"), "title": title_line,
            "body": body.split("\n\n", 1)[-1].strip() if "\n\n" in body else body,
            "content_hash": fm.get("content_hash", ""),
        }
    return out


def reconcile(table, md_dir):
    files = read_md_files(md_dir)
    indexed = {}
    for r in scan_all(table).to_pylist():
        indexed[r["chunk_id"]] = r
    changed, deleted, new = [], [], []
    for mid, f in files.items():
        cid = mid + "#c0"
        if cid not in indexed:
            new.append(mid)
        elif indexed[cid]["content_hash"] != f["content_hash"]:
            changed.append(mid)
    for cid in indexed:
        if cid.removesuffix("#c0") not in files:
            deleted.append(cid)
    return {"changed": sorted(changed), "deleted": sorted(deleted), "new": sorted(new)}, files


def detect_stale(table, expected_model, dim):
    bad = []
    for r in scan_all(table).to_pylist():
        vec = r["vector"] or []
        reasons = []
        if r["model"] != expected_model:
            reasons.append(f"model={r['model']}")
        if r["dimensions"] != dim or len(vec) != dim:
            reasons.append(f"dimensions field={r['dimensions']} actual={len(vec)} dim={dim}")
        if vec and all(float(x) == 0.0 for x in vec):
            reasons.append("zero vector")
        if any(not np.isfinite(float(x)) for x in vec):
            reasons.append("non-finite values")
        if reasons:
            bad.append({"chunk_id": r["chunk_id"], "reasons": reasons})
    return bad


def dir_size(path):
    total = 0
    for root, _dirs, files in os.walk(path):
        for f in files:
            try:
                total += os.path.getsize(os.path.join(root, f))
            except OSError:
                pass
    return total


# ------------------------------------------------------------------ checks ----
class Ctx:
    def __init__(self, data_dir, embedder):
        self.data_dir = Path(data_dir)
        self.db_dir = self.data_dir / "lancedb"
        self.md_dir = self.data_dir / "md"
        self.embedder = embedder
        self.corpus = make_corpus()
        self.vectors = {}   # chunk_id -> vector (main corpus)
        self.db = None
        self.table = None
        self.dim = get_dim(embedder)
        self.results = {}
        self.perf = {}

    def record(self, cid, ok, detail, ms=None):
        self.results[cid] = {"pass": bool(ok), "detail": detail, "ms": ms}
        mark = "PASS" if ok else "FAIL"
        print(f"[{mark}] check {cid}: {detail}" + (f" ({ms:.1f} ms)" if ms is not None else ""))

    def embed_doc(self, d):
        return self.embedder.embed(doc_text(d), "doc")

    def embed_body(self, title, body):
        return self.embedder.embed(f"{title}: {body}", "doc")


def run_checks(ctx):
    import lancedb

    # 1. create db in scratch dir
    t0 = time.perf_counter()
    ctx.data_dir.mkdir(parents=True, exist_ok=True)
    if ctx.db_dir.exists():
        shutil.rmtree(ctx.db_dir)
    ctx.db = lancedb.connect(str(ctx.db_dir))
    t1 = (time.perf_counter() - t0) * 1000
    ctx.record(1, ctx.db_dir.exists(),
               f"db created at {ctx.db_dir} (lancedb {lancedb.__version__})", t1)

    # embed corpus first so dim is runtime-true
    for d in ctx.corpus:
        ctx.vectors[d["chunk_id"]] = ctx.embed_doc(d)
    ctx.dim = len(next(iter(ctx.vectors.values())))

    # 2. schema
    ctx.table = ctx.db.create_table("memories_vec", schema=make_schema(ctx.dim), exist_ok=True)
    names = [f.name for f in ctx.table.schema]
    expect = ["chunk_id", "memory_id", "workspace_id", "project_id", "lifecycle",
              "content_hash", "file_ref", "provider", "model", "dimensions", "vector"]
    ctx.record(2, names == expect, f"schema fields={names} dim={ctx.dim} "
               f"vector_type={ctx.table.schema.field('vector').type}")

    # 3. insert 24, filtered readback, count
    t0 = time.perf_counter()
    rows = [make_row(d, ctx.vectors[d["chunk_id"]]) for d in ctx.corpus]
    ctx.table.add(rows_to_arrow(rows, ctx.dim))
    n = ctx.table.count_rows()
    ws_a = rows_where(ctx.table, "workspace_id = 'ws-a'").num_rows
    ctx.record(3, n == 24 and ws_a == sum(1 for d in ctx.corpus if d["workspace_id"] == "ws-a"),
               f"count_rows={n} ws-a filtered={ws_a}", (time.perf_counter() - t0) * 1000)

    # 10. persistence in a fresh process (run early, table is pristine)
    probe_path = ctx.data_dir / "probe_vector.json"
    target = ctx.corpus[6]
    probe_path.write_text(json.dumps(ctx.vectors[target["chunk_id"]]))
    snippet = (
        "import json,sys,lancedb;"
        "db=lancedb.connect(sys.argv[1]); t=db.open_table('memories_vec');"
        "v=json.load(open(sys.argv[2]));"
        "r=t.search(v).limit(1).to_arrow();"
        "print(json.dumps({'count':t.count_rows(),'top1':r.column('chunk_id').to_pylist()[0]}))"
    )
    t0 = time.perf_counter()
    try:
        out = subprocess.run([sys.executable, "-c", snippet, str(ctx.db_dir), str(probe_path)],
                             capture_output=True, text=True, timeout=120)
        got = json.loads(out.stdout.strip().splitlines()[-1]) if out.returncode == 0 else {}
        ok = got.get("count") == 24 and got.get("top1") == target["chunk_id"]
        ctx.record(10, ok, f"fresh process count={got.get('count')} top1={got.get('top1')} "
                           f"stderr_tail={out.stderr.strip()[-200:]}",
                   (time.perf_counter() - t0) * 1000)
    except Exception as e:
        ctx.record(10, False, f"subprocess failed: {type(e).__name__}: {e}")

    # 4. update a record
    ctx.table.update(where=f"chunk_id = '{ctx.corpus[1]['chunk_id']}'",
                     values={"lifecycle": "archived"})
    got = rows_where(ctx.table, f"chunk_id = '{ctx.corpus[1]['chunk_id']}'").to_pylist()
    ctx.record(4, bool(got) and got[0]["lifecycle"] == "archived",
               f"mem-002 lifecycle now {got[0]['lifecycle'] if got else 'MISSING'}")

    # 6. upsert same chunk_id twice -> single row, latest values
    d3 = ctx.corpus[2]
    v2 = ctx.embed_doc(d3)
    up = make_row(d3, v2, model="nomic-embed-text-upsert-test")
    tbl_up = rows_to_arrow([up], ctx.dim)
    ctx.table.merge_insert("chunk_id").when_matched_update_all().when_not_matched_insert_all().execute(tbl_up)
    ctx.table.merge_insert("chunk_id").when_matched_update_all().when_not_matched_insert_all().execute(tbl_up)
    got = rows_where(ctx.table, f"chunk_id = '{d3['chunk_id']}'").to_pylist()
    ctx.record(6, len(got) == 1 and got[0]["model"] == "nomic-embed-text-upsert-test"
               and ctx.table.count_rows() == 24,
               f"rows for chunk={len(got)} model={got[0]['model'] if got else 'MISSING'} total={ctx.table.count_rows()}")
    # restore pristine model tag for later stale-detection cleanliness
    ctx.table.update(where=f"chunk_id = '{d3['chunk_id']}'", values={"model": MODEL})

    # 5. delete a record, verify search no longer returns it
    d5 = ctx.corpus[4]
    ctx.table.delete(f"chunk_id = '{d5['chunk_id']}'")
    ids = [c for c, _d in search_ids(ctx.table, ctx.vectors[d5["chunk_id"]], limit=5)]
    still = rows_where(ctx.table, f"chunk_id = '{d5['chunk_id']}'").num_rows
    ctx.record(5, d5["chunk_id"] not in ids and still == 0 and ctx.table.count_rows() == 23,
               f"deleted {d5['chunk_id']}; in top5={d5['chunk_id'] in ids} scan_rows={still} total={ctx.table.count_rows()}")

    # 7. vector search: self-hit at ~0 + paraphrase in top3 (live-dependent)
    t0 = time.perf_counter()
    seed = ctx.corpus[3]
    self_hits = search_ids(ctx.table, ctx.vectors[seed["chunk_id"]], limit=3)
    paraphrase_detail, paraphrase_ok = "not run", False
    paraphrase_hits = []
    try:
        qv = ctx.embedder.embed(PARAPHRASE_QUERY, "query")
        paraphrase_hits = search_ids(ctx.table, qv, limit=3)
        paraphrase_ok = any(c == PARAPHRASE_TARGET_ID + "#c0" for c, _ in paraphrase_hits)
        paraphrase_detail = (f"paraphrase top3={paraphrase_hits}")
    except Exception as e:
        paraphrase_detail = f"paraphrase BLOCKED: {type(e).__name__}: {e}"
    ok7 = self_hits and self_hits[0][0] == seed["chunk_id"] and abs(self_hits[0][1]) < 1e-6 and paraphrase_ok
    ctx.record(7, ok7, f"self top1={self_hits[:1]} target={PARAPHRASE_TARGET_ID}; {paraphrase_detail}",
               (time.perf_counter() - t0) * 1000)
    ctx.results[7]["mode"] = ctx.embedder.mode

    # 8. metadata filters incl cross-workspace exclusion
    hits_b = search_ids(ctx.table, ctx.vectors[PARAPHRASE_TARGET_ID + "#c0"], limit=5,
                        where="workspace_id = 'ws-b'")
    struct_b = rows_where(ctx.table, "workspace_id = 'ws-b'").to_pylist()
    combo = search_ids(ctx.table, ctx.vectors[ctx.corpus[0]["chunk_id"]], limit=5,
                       where="workspace_id = 'ws-a' AND lifecycle = 'active'")
    cross_ok = (PARAPHRASE_TARGET_ID + "#c0") not in [c for c, _ in hits_b]
    # mem-002 was flipped to archived in check 4, so exclude it from "active"
    expected_combo = {d["chunk_id"] for d in ctx.corpus
                      if d["workspace_id"] == "ws-a" and d["lifecycle"] == "active"
                      and d["memory_id"] != ctx.corpus[1]["memory_id"]}
    combo_ok = bool(combo) and all(c in expected_combo for c, _ in combo)
    ctx.record(8, cross_ok and combo_ok,
               f"ws-b filtered search excludes {PARAPHRASE_TARGET_ID}: {cross_ok} (hits={[c for c,_ in hits_b]}); "
               f"ws-a+active combined hits={[c for c,_ in combo]} ok={combo_ok}")

    # 9. stored dimensions int equals actual vector length, all rows
    allrows = scan_all(ctx.table).to_pylist()
    mism = [r["chunk_id"] for r in allrows if r["dimensions"] != len(r["vector"])]
    ctx.record(9, not mism, f"checked {len(allrows)} rows, mismatches={mism}")

    # 11. rebuild from md files only (separate table), mutate, reconcile, sync
    write_md_files(ctx.corpus, ctx.md_dir)
    md_table = ctx.db.create_table("memories_md", schema=make_schema(ctx.dim), exist_ok=True)
    files = read_md_files(ctx.md_dir)
    md_rows = []
    for mid, f in sorted(files.items()):
        if mid in {d["memory_id"] for d in ctx.corpus}:
            vec = ctx.vectors[mid + "#c0"]
            doc = next(d for d in ctx.corpus if d["memory_id"] == mid)
        else:
            vec = ctx.embed_body(f["title"], f["body"])
            doc = NEW_DOC
        md_rows.append(make_row({**doc, "content_hash": f["content_hash"]}, vec))
    md_table.add(rows_to_arrow(md_rows, ctx.dim))
    base, _ = reconcile(md_table, ctx.md_dir)
    # (a) modify one file, (b) delete one file, (c) add one file
    mod_doc = next(d for d in ctx.corpus if d["memory_id"] == MODIFIED_TARGET_ID)
    new_body = mod_doc["body"] + MODIFIED_BODY_SUFFIX
    mod_entry = {**mod_doc, "body": new_body,
                 "content_hash": hashlib.sha256(new_body.encode()).hexdigest()}
    write_md_files([mod_entry], ctx.md_dir)
    Path(ctx.md_dir / "mem-005.md").unlink(missing_ok=True)
    write_md_files([NEW_DOC], ctx.md_dir)
    det, files2 = reconcile(md_table, ctx.md_dir)
    # apply sync: delete removed, upsert changed+new
    for cid in det["deleted"]:
        md_table.delete(f"chunk_id = '{cid}'")
    sync_rows = []
    for mid in det["changed"] + det["new"]:
        f = files2[mid]
        vec = ctx.embed_body(f["title"], f["body"])
        base_doc = next((d for d in ctx.corpus if d["memory_id"] == mid), NEW_DOC)
        sync_rows.append(make_row({**base_doc, "title": f["title"], "body": f["body"],
                                   "content_hash": f["content_hash"]}, vec))
    if sync_rows:
        md_table.merge_insert("chunk_id").when_matched_update_all().when_not_matched_insert_all().execute(
            rows_to_arrow(sync_rows, ctx.dim))
    hits_mod = search_ids(md_table, ctx.embed_body(mod_entry["title"], new_body), limit=3)
    gone = rows_where(md_table, "chunk_id = 'mem-005#c0'").num_rows
    det_ok = (base == {"changed": [], "deleted": [], "new": []}
              and det["changed"] == [MODIFIED_TARGET_ID]
              and det["deleted"] == ["mem-005#c0"] and det["new"] == ["mem-025"]
              and gone == 0 and hits_mod and hits_mod[0][0] == MODIFIED_TARGET_ID + "#c0")
    ctx.record(11, det_ok,
               f"baseline reconcile={base}; after edits changed={det['changed']} deleted={det['deleted']} "
               f"new={det['new']}; post-sync modified top1={hits_mod[:1]} deleted_rows={gone}")

    # 12. stale embedding detection
    bad1 = make_row(ctx.corpus[7], ctx.vectors[ctx.corpus[7]["chunk_id"]],
                    model="wrong-model-x")
    bad1["chunk_id"] = "mem-999#c0"; bad1["memory_id"] = "mem-999"
    bad2 = make_row(ctx.corpus[8], [0.0] * ctx.dim)
    bad2["chunk_id"] = "mem-998#c0"; bad2["memory_id"] = "mem-998"
    ctx.table.add(rows_to_arrow([bad1, bad2], ctx.dim))
    flagged = detect_stale(ctx.table, MODEL, ctx.dim)
    flagged_ids = {f["chunk_id"] for f in flagged}
    ctx.table.delete("chunk_id IN ('mem-999#c0', 'mem-998#c0')")
    ctx.record(12, {"mem-999#c0", "mem-998#c0"} <= flagged_ids,
               f"flagged={flagged}")

    # 13. recovery: delete whole db dir, rebuild from md files, search works
    t0 = time.perf_counter()
    shutil.rmtree(ctx.db_dir)
    ctx.db = lancedb.connect(str(ctx.db_dir))
    rebuilt = ctx.db.create_table("memories_vec", schema=make_schema(ctx.dim))
    files3 = read_md_files(ctx.md_dir)
    reb_rows = []
    for mid, f in sorted(files3.items()):
        src = next((d for d in ctx.corpus if d["memory_id"] == mid), NEW_DOC)
        vec = ctx.embed_body(f["title"], f["body"])
        reb_rows.append(make_row({**src, "title": f["title"], "content_hash": f["content_hash"]}, vec))
    rebuilt.add(rows_to_arrow(reb_rows, ctx.dim))
    ctx.table = rebuilt
    try:
        qv = ctx.embedder.embed(PARAPHRASE_QUERY, "query")
        rhits = search_ids(ctx.table, qv, limit=3)
        rok = any(c == PARAPHRASE_TARGET_ID + "#c0" for c, _ in rhits)
        rdetail = f"paraphrase after rebuild top3={rhits}"
    except Exception as e:
        rok, rdetail = False, f"paraphrase after rebuild BLOCKED: {type(e).__name__}: {e}"
    ctx.record(13, ctx.table.count_rows() == len(files3) and rok,
               f"rows={ctx.table.count_rows()} files={len(files3)}; {rdetail}",
               (time.perf_counter() - t0) * 1000)

    # 16. performance (own tables; 24=live vectors, 500=SIMULATED vectors)
    perf = {}
    t0 = time.perf_counter()
    p24 = ctx.db.create_table("memories_perf24", schema=make_schema(ctx.dim))
    p24.add(rows_to_arrow([make_row(d, ctx.vectors[d["chunk_id"]]) for d in ctx.corpus], ctx.dim))
    perf["build24_insert_ms"] = (time.perf_counter() - t0) * 1000
    t0 = time.perf_counter()
    sim_rows = []
    for i in range(500):
        d = dict(ctx.corpus[i % len(ctx.corpus)])
        d = {**d, "memory_id": f"sim-{i:03d}", "chunk_id": f"sim-{i:03d}#c0"}
        d["body"] = f"{d['body']} variant {i}"
        vec = simulated_vector(doc_text(d), ctx.dim)
        sim_rows.append(make_row(d, vec, model="simulated"))
    perf["gen500_simulated_vectors_ms"] = (time.perf_counter() - t0) * 1000
    t0 = time.perf_counter()
    p500 = ctx.db.create_table("memories_perf500", schema=make_schema(ctx.dim))
    p500.add(rows_to_arrow(sim_rows, ctx.dim))
    perf["build500_insert_ms"] = (time.perf_counter() - t0) * 1000

    def time_searches(table, queries, label):
        for q in queries[:2]:  # warmup, not counted
            table.search(q).limit(5).to_arrow()
        times, errs = [], 0
        for q in queries:
            t0 = time.perf_counter()
            try:
                r = table.search(q).limit(5).to_arrow()
                if r.num_rows == 0:
                    errs += 1
                times.append((time.perf_counter() - t0) * 1000)
            except Exception:
                errs += 1
                times.append((time.perf_counter() - t0) * 1000)
        perf[label] = {"n": len(times), "errors": errs,
                       "mean_ms": round(float(np.mean(times)), 2),
                       "max_ms": round(float(np.max(times)), 2),
                       "min_ms": round(float(np.min(times)), 2)}
        return times

    q24 = [ctx.vectors[d["chunk_id"]] for d in ctx.corpus[:20]]
    time_searches(p24, q24, "search24")
    q500 = [sim_rows[i]["vector"] for i in range(0, 500, 25)][:20]
    time_searches(p500, q500, "search500")
    perf["db_dir_bytes"] = dir_size(ctx.db_dir)
    perf["loadavg"] = list(os.getloadavg()) if hasattr(os, "getloadavg") else None
    perf["cpu_count"] = os.cpu_count()
    ctx.perf = perf
    ctx.record(16, perf["search24"]["errors"] == 0 and perf["search500"]["errors"] == 0,
               f"perf={json.dumps(perf)}")

    # 15. backup/restore by filesystem copy of the whole db dir
    backup_dir = ctx.data_dir / "backup"
    t0 = time.perf_counter()
    if backup_dir.exists():
        shutil.rmtree(backup_dir)
    shutil.copytree(ctx.db_dir, backup_dir)
    ctx.table.delete("chunk_id = 'mem-002#c0'")
    after_del = rows_where(ctx.table, "chunk_id = 'mem-002#c0'").num_rows
    shutil.rmtree(ctx.db_dir)
    shutil.copytree(backup_dir, ctx.db_dir)
    ctx.db = lancedb.connect(str(ctx.db_dir))
    ctx.table = ctx.db.open_table("memories_vec")
    after_restore = rows_where(ctx.table, "chunk_id = 'mem-002#c0'").num_rows
    ctx.record(15, after_del == 0 and after_restore == 1,
               f"method=filesystem copytree of db dir (lancedb table.restore not used); "
               f"rows after delete={after_del} after restore={after_restore} "
               f"total={ctx.table.count_rows()}", (time.perf_counter() - t0) * 1000)

    # 14. concurrency: two subprocesses append+search, 3 parallel rounds.
    # Appended rows use SIMULATED vectors (labeled); searches are real.
    worker = (
        "import json,sys,time,lancedb,pyarrow as pa;"
        "db=lancedb.connect(sys.argv[1]); t=db.open_table('memories_vec');"
        "schema=t.schema; dim=schema.field('vector').type.list_size;"
        "print('START',sys.argv[2],flush=True);"
        "import hashlib,numpy as np;"
        "seed=int(hashlib.sha256(sys.argv[2].encode()).hexdigest()[:8],16);"
        "rng=np.random.default_rng(seed); v=rng.standard_normal(dim).astype('float32'); v=(v/float(__import__('numpy').linalg.norm(v))).tolist();"
        "row={'chunk_id':sys.argv[2],'memory_id':sys.argv[2].split('#')[0],'workspace_id':'ws-a','project_id':'proj-alpha','lifecycle':'active','content_hash':'conc','file_ref':'conc','provider':'poc-concurrency','model':'simulated','dimensions':dim,'vector':v};"
        "tbl=pa.table({k:[row[k]] for k in row if k!='vector'},schema=schema.remove('vector')) if False else None;"
        "cols={f.name:[row[f.name]] for f in schema}; t.add(pa.table(cols,schema=schema));"
        "r=t.search(v).limit(3).to_arrow(); print('OK',sys.argv[2],t.count_rows(),r.column('chunk_id').to_pylist()[:1])"
    )
    conc_log, conc_ok = [], True
    for rnd in range(3):
        procs = []
        for side in ("a", "b"):
            cid = f"conc-{side}-{rnd}#c0"
            procs.append(subprocess.Popen(
                [sys.executable, "-c", worker, str(ctx.db_dir), cid],
                stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True))
        for p in procs:
            try:
                o, e = p.communicate(timeout=120)
            except subprocess.TimeoutExpired:
                p.kill(); o, e = p.communicate()
                conc_ok = False
                conc_log.append("TIMEOUT")
                continue
            conc_log.append(f"rc={p.returncode} out={o.strip()[-160:]!r} err_tail={e.strip()[-300:]!r}")
            if p.returncode != 0 or "OK " not in o:
                conc_ok = False
    try:
        ctx.table = ctx.db.open_table("memories_vec")  # fresh handle, latest version
        present = sum(rows_where(ctx.table, f"chunk_id = 'conc-{s}-{r}#c0'").num_rows
                      for s in "ab" for r in range(3))
    except Exception as e:
        present = -1
        conc_log.append(f"post-check read failed: {type(e).__name__}: {e}")
    ctx.record(14, conc_ok and present == 6,
               f"6 parallel append+search attempts; all_rc_ok={conc_ok} rows_present={present}; log={conc_log[:2]}... tail={conc_log[-1:] if conc_log else []}")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--export-texts", metavar="PATH")
    ap.add_argument("--data-dir", default=os.environ.get("POC_DATA_DIR") or str(Path.home() / "p7-poc-data"))
    args = ap.parse_args()
    if args.export_texts:
        export_texts(args.export_texts)
        return 0

    vectors_path = os.environ.get("POC_VECTORS_JSON") or str(Path(args.data_dir) / "live_vectors.json")
    embedder = LiveEmbedder(vectors_path)
    print(f"embedder mode: {embedder.mode} (base={OLLAMA_BASE_URL} model={MODEL})")
    print(f"platform: {platform.platform()} python={sys.version.split()[0]}")
    ctx = Ctx(args.data_dir, embedder)
    try:
        run_checks(ctx)
    except Exception:
        traceback.print_exc()
        ctx.results["fatal"] = f"see traceback above"
    out = {
        "embedder_mode": embedder.mode,
        "model": MODEL, "dim": ctx.dim,
        "checks": {str(k): v for k, v in ctx.results.items()},
        "perf": ctx.perf,
        "db_dir": str(ctx.db_dir), "md_dir": str(ctx.md_dir),
        "data_dir_bytes": dir_size(ctx.data_dir),
    }
    rpath = Path(args.data_dir) / "results.json"
    rpath.parent.mkdir(parents=True, exist_ok=True)
    rpath.write_text(json.dumps(out, indent=1, default=str))
    print(f"\nresults written to {rpath}")
    fails = [k for k, v in ctx.results.items() if not (isinstance(v, dict) and v.get("pass"))]
    print(f"checks: {len(ctx.results)} recorded, failing/blocked: {fails}")
    return 1 if fails else 0


if __name__ == "__main__":
    raise SystemExit(main())
