# Embed every text in a corpus_texts.json export via live Ollama (Windows side).
# Why this exists: WSL on this host cannot reach Windows localhost (measured
# connection-refused during P7). poc_lancedb.py tries live HTTP from WSL first
# and falls back to the vectors file this script produces. On a host where WSL
# localhost forwarding works, this script is not needed.
# Input format: {"entries":[{"key":"<sha256 hex of utf8 text>","text":"...","kind":"doc|query"}]}
# Output format: {"meta":{...},"vectors":{"<key>":[floats]}}
param(
  [Parameter(Mandatory=$true)][string]$TextsFile,
  [Parameter(Mandatory=$true)][string]$OutFile,
  [string]$BaseUrl = "http://localhost:11434",
  [string]$Model = "nomic-embed-text"
)
$ErrorActionPreference = "Stop"
$export = Get-Content -Raw -Path $TextsFile | ConvertFrom-Json
$vectors = @{}
foreach ($e in $export.entries) {
  $body = @{ model = $Model; input = $e.text } | ConvertTo-Json -Compress
  $r = Invoke-RestMethod -Uri "$BaseUrl/api/embed" -Method Post -ContentType "application/json" -Body $body -TimeoutSec 120
  $vectors[$e.key] = @($r.embeddings[0])
  Write-Host "embedded $($e.kind) key=$($e.key.Substring(0,12))... dim=$(@($r.embeddings[0]).Count)"
}
$out = @{ meta = @{ model = $Model; base_url = $BaseUrl; count = $vectors.Count; generated_at = (Get-Date).ToString("o"); source = "live Ollama via embed_live.ps1 (Windows side)" }; vectors = $vectors }
$out | ConvertTo-Json -Depth 10 | Set-Content -Path $OutFile -Encoding utf8
Write-Host "wrote $OutFile with $($vectors.Count) vectors"
