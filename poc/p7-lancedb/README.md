# P7 LanceDB POC (throwaway)

Isolated Python proof of concept for P7 workstreams C and D: verify the
installed Ollama nomic-embed-text model, then test LanceDB as a derived
vector index on synthetic data only. This code is a throwaway instrument for
one decision. It is not production code and adds no production dependency.
Reports: `docs/reports/P7C-OLLAMA-EMBEDDING-VERIFICATION.md` and
`docs/reports/P7D-LANCEDB-PROOF-OF-CONCEPT.md`.

## Layout

- `verify_ollama.ps1` — Workstream C: real HTTP checks against Ollama (Windows).
- `poc_lancedb.py` — Workstream D: checks 1-16 against LanceDB, plus
  `--export-texts` mode.
- `embed_live.ps1` — embeds exported texts via live Ollama (Windows side).
- `test_poc_lancedb.py` — pytest suite (simulated embedder, plus one live
  test that skips when live vectors are unavailable).

## Rerun from a clean machine state

Prereqs: Ollama running locally with `nomic-embed-text` installed; `uv`
available; a Linux or WSL shell for the Python parts (Windows Python may be
blocked by Code Integrity, as on the original host).

Step 1 — scratch venv (WSL):

```bash
uv venv $HOME/p7-poc-venv --python 3.12
source $HOME/p7-poc-venv/bin/activate
uv pip install lancedb pyarrow pytest httpx numpy
uv pip list   # record versions; original run: lancedb 0.42.1, pyarrow 26.0.1, python 3.12.16
```

Step 2 — export every text that needs a live embedding (WSL):

```bash
export POC_DATA_DIR=$HOME/p7-poc-data
mkdir -p $HOME/p7-poc-data /tmp/p7-share
python poc/p7-lancedb/poc_lancedb.py --export-texts /tmp/p7-share/corpus_texts.json
```

Step 3 — live embedding. First try the direct path: if the Python process
can reach `http://localhost:11434`, skip this step entirely and the POC
embeds live itself. On the original host WSL could not reach Windows
localhost (measured connection refused), so the bridge was used. From
Windows PowerShell:

```powershell
powershell -File poc/p7-lancedb/embed_live.ps1 `
  -TextsFile C:/path/to/corpus_texts.json `
  -OutFile C:/path/to/live_vectors.json
```

Copy `live_vectors.json` into `$POC_DATA_DIR/` on the bash side. The POC
loader accepts the BOM PowerShell writes.

Step 4 — run the POC (WSL):

```bash
POC_DATA_DIR=$HOME/p7-poc-data python poc/p7-lancedb/poc_lancedb.py
# writes $POC_DATA_DIR/results.json; exit 0 = all 16 checks pass
```

Step 5 — run the tests (WSL):

```bash
python -m pytest poc/p7-lancedb/test_poc_lancedb.py -v
# original run: 9 passed; the live test skips if no live vectors are reachable
```

## Env vars

- `POC_DATA_DIR` — scratch dir for DB, md files, backup, results
  (default `$HOME/p7-poc-data`).
- `POC_VECTORS_JSON` — live vectors file override
  (default `$POC_DATA_DIR/live_vectors.json`).
- `OLLAMA_BASE_URL` — default `http://localhost:11434`.
- `POC_MODEL` — default `nomic-embed-text`.

## Notes

- The 500-document set and the concurrency appends use deterministic
  simulated vectors, labeled `model=simulated` in the data and in every
  report. Live vectors are used for all correctness checks.
- All content is synthetic. No production database is ever connected to.
- Data stays under `$POC_DATA_DIR` (outside the repo). The repo poc dir
  holds code and docs only; see `.gitignore`.
