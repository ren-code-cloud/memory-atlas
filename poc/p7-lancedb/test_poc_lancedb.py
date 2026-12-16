"""Pytest suite for the P7 LanceDB POC.

Most tests inject a simulated embedder (fast, deterministic, no network).
One test uses live nomic-embed-text vectors when they are reachable (live
HTTP from this process, or a vectors file from embed_live.ps1) and skips
otherwise. Run with the scratch venv: pytest poc/p7-lancedb/test_poc_lancedb.py -v
"""
import hashlib
import json
import subprocess
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).parent))

import lancedb
import poc_lancedb as poc

DIM = 32


@pytest.fixture()
def ctx(tmp_path):
    c = poc.Ctx(tmp_path / "data", poc.SimulatedEmbedder(dim=DIM))
    c.data_dir.mkdir(parents=True, exist_ok=True)
    c.db = lancedb.connect(str(c.db_dir))
    for d in c.corpus:
        c.vectors[d["chunk_id"]] = c.embed_doc(d)
    c.dim = DIM
    c.table = c.db.create_table("memories_vec", schema=poc.make_schema(DIM))
    rows = [poc.make_row(d, c.vectors[d["chunk_id"]]) for d in c.corpus]
    c.table.add(poc.rows_to_arrow(rows, DIM))
    return c


def test_insert_count_and_filter(ctx):
    assert ctx.table.count_rows() == 24
    ws_a = poc.rows_where(ctx.table, "workspace_id = 'ws-a'")
    assert ws_a.num_rows == sum(1 for d in ctx.corpus if d["workspace_id"] == "ws-a")


def test_update_then_delete(ctx):
    d = ctx.corpus[1]
    ctx.table.update(where=f"chunk_id = '{d['chunk_id']}'", values={"lifecycle": "archived"})
    got = poc.rows_where(ctx.table, f"chunk_id = '{d['chunk_id']}'").to_pylist()
    assert got[0]["lifecycle"] == "archived"
    ctx.table.delete(f"chunk_id = '{d['chunk_id']}'")
    assert poc.rows_where(ctx.table, f"chunk_id = '{d['chunk_id']}'").num_rows == 0
    assert ctx.table.count_rows() == 23


def test_upsert_keeps_single_row_latest_values(ctx):
    d = ctx.corpus[2]
    up = poc.make_row(d, ctx.vectors[d["chunk_id"]], model="upserted-model")
    tbl = poc.rows_to_arrow([up], DIM)
    bi = ctx.table.merge_insert("chunk_id").when_matched_update_all().when_not_matched_insert_all()
    bi.execute(tbl)
    bi.execute(tbl)
    got = poc.rows_where(ctx.table, f"chunk_id = '{d['chunk_id']}'").to_pylist()
    assert len(got) == 1 and got[0]["model"] == "upserted-model"
    assert ctx.table.count_rows() == 24


def test_search_self_hit_and_workspace_exclusion(ctx):
    seed = next(d for d in ctx.corpus if d["memory_id"] == poc.PARAPHRASE_TARGET_ID)
    hits = poc.search_ids(ctx.table, ctx.vectors[seed["chunk_id"]], limit=3)
    assert hits[0][0] == seed["chunk_id"] and abs(hits[0][1]) < 1e-6
    filtered = poc.search_ids(ctx.table, ctx.vectors[seed["chunk_id"]], limit=5,
                              where="workspace_id = 'ws-b'")
    assert seed["chunk_id"] not in [c for c, _ in filtered]


def test_dimensions_field_matches_actual_lengths(ctx):
    rows = poc.scan_all(ctx.table).to_pylist()
    assert rows and all(r["dimensions"] == len(r["vector"]) == DIM for r in rows)


def test_reconcile_detects_changed_deleted_new(ctx):
    poc.write_md_files(ctx.corpus, ctx.md_dir)
    md_table = ctx.db.create_table("memories_md", schema=poc.make_schema(DIM))
    rows = [poc.make_row(d, ctx.vectors[d["chunk_id"]]) for d in ctx.corpus]
    md_table.add(poc.rows_to_arrow(rows, DIM))
    base, _ = poc.reconcile(md_table, ctx.md_dir)
    assert base == {"changed": [], "deleted": [], "new": []}

    mod = next(d for d in ctx.corpus if d["memory_id"] == poc.MODIFIED_TARGET_ID)
    new_body = mod["body"] + poc.MODIFIED_BODY_SUFFIX
    poc.write_md_files([{**mod, "body": new_body,
                         "content_hash": hashlib.sha256(new_body.encode()).hexdigest()}], ctx.md_dir)
    (ctx.md_dir / "mem-005.md").unlink()
    poc.write_md_files([poc.NEW_DOC], ctx.md_dir)
    det, _files = poc.reconcile(md_table, ctx.md_dir)
    assert det == {"changed": [poc.MODIFIED_TARGET_ID],
                   "deleted": ["mem-005#c0"], "new": ["mem-025"]}


def test_stale_detection_flags_bad_rows(ctx):
    bad = poc.make_row(ctx.corpus[7], ctx.vectors[ctx.corpus[7]["chunk_id"]], model="wrong")
    bad["chunk_id"], bad["memory_id"] = "mem-999#c0", "mem-999"
    zero = poc.make_row(ctx.corpus[8], [0.0] * DIM)
    zero["chunk_id"], zero["memory_id"] = "mem-998#c0", "mem-998"
    ctx.table.add(poc.rows_to_arrow([bad, zero], DIM))
    flagged = {f["chunk_id"] for f in poc.detect_stale(ctx.table, poc.MODEL, DIM)}
    assert {"mem-999#c0", "mem-998#c0"} <= flagged


def test_persistence_fresh_process(ctx):
    vec_path = ctx.data_dir / "probe.json"
    vec_path.write_text(json.dumps(ctx.vectors[ctx.corpus[3]["chunk_id"]]))
    snippet = (
        "import json,sys,lancedb;"
        "db=lancedb.connect(sys.argv[1]); t=db.open_table('memories_vec');"
        "v=json.load(open(sys.argv[2]));"
        "r=t.search(v).limit(1).to_arrow();"
        "print(json.dumps({'count':t.count_rows(),'top1':r.column('chunk_id').to_pylist()[0]}))"
    )
    out = subprocess.run([sys.executable, "-c", snippet, str(ctx.db_dir), str(vec_path)],
                         capture_output=True, text=True, timeout=120)
    assert out.returncode == 0, out.stderr
    got = json.loads(out.stdout.strip().splitlines()[-1])
    assert got == {"count": 24, "top1": ctx.corpus[3]["chunk_id"]}


@pytest.mark.skipif(
    poc.LiveEmbedder(str(Path.home() / "p7-poc-data" / "live_vectors.json")).mode == "unavailable",
    reason="live vectors unavailable (no WSL HTTP route to Ollama, no vectors file)",
)
def test_live_paraphrase_retrieval(tmp_path):
    emb = poc.LiveEmbedder(str(Path.home() / "p7-poc-data" / "live_vectors.json"))
    corpus = poc.make_corpus()
    dim = len(emb.embed(poc.doc_text(corpus[0]), "doc"))
    db = lancedb.connect(str(tmp_path / "db"))
    t = db.create_table("memories_vec", schema=poc.make_schema(dim))
    rows = [poc.make_row(d, emb.embed(poc.doc_text(d), "doc")) for d in corpus]
    t.add(poc.rows_to_arrow(rows, dim))
    qv = emb.embed(poc.PARAPHRASE_QUERY, "query")
    top3 = [c for c, _ in poc.search_ids(t, qv, limit=3)]
    assert poc.PARAPHRASE_TARGET_ID + "#c0" in top3
