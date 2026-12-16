# P7 Workstream C: verify installed Ollama nomic-embed-text with real HTTP calls.
# Run on Windows PowerShell. Writes a JSON results file and prints a summary.
# No model download, no config change. Read-only against the Ollama API.
param(
  [string]$BaseUrl = "http://localhost:11434",
  [string]$Model = "nomic-embed-text",
  [string]$OllamaExe = "C:/Users/Async Dev/AppData/Local/Programs/Ollama/ollama.exe",
  [string]$OutFile = "$env:TEMP/p7c-verify-results.json"
)
$ErrorActionPreference = "Continue"
$results = [ordered]@{ base_url = $BaseUrl; model = $Model; captured_at = (Get-Date).ToString("o") }

function PostJson($Path, $Body) {
  $json = $Body | ConvertTo-Json -Depth 6 -Compress
  return Invoke-RestMethod -Uri "$BaseUrl$Path" -Method Post -ContentType "application/json" -Body $json -TimeoutSec 120
}
function GetJson($Path) {
  return Invoke-RestMethod -Uri "$BaseUrl$Path" -Method Get -TimeoutSec 30
}
function EmbedApi($Text) {
  $r = PostJson "/api/embed" @{ model = $Model; input = $Text }
  return @{ vector = @($r.embeddings[0]); keys = @($r.PSObject.Properties.Name); raw_model = $r.model }
}
function Cosine($A, $B) {
  $dot = 0.0; $na = 0.0; $nb = 0.0
  for ($i = 0; $i -lt $A.Count; $i++) { $dot += $A[$i] * $B[$i]; $na += $A[$i] * $A[$i]; $nb += $B[$i] * $B[$i] }
  if ($na -eq 0 -or $nb -eq 0) { return $null }
  return $dot / ([Math]::Sqrt($na) * [Math]::Sqrt($nb))
}
function Norm($A) { $s = 0.0; foreach ($x in $A) { $s += $x * $x }; return [Math]::Sqrt($s) }
function Stats($Xs) {
  $m = ($Xs | Measure-Object -Average -Maximum -Minimum)
  return @{ mean_ms = [Math]::Round($m.Average, 2); max_ms = [Math]::Round($m.Maximum, 2); min_ms = [Math]::Round($m.Minimum, 2); samples_ms = @($Xs | ForEach-Object { [Math]::Round($_, 2) }) }
}

# 1. Version
try { $ver = (& $OllamaExe --version 2>&1 | Out-String).Trim(); $results.version = $ver } catch { $results.version_error = $_.Exception.Message }

# 2. Tags + show
try {
  $tags = GetJson "/api/tags"
  $m = $tags.models | Where-Object { $_.name -like "*nomic-embed-text*" } | Select-Object -First 1
  $results.tags = @{ present = ($null -ne $m); name = $m.name; size_bytes = $m.size; modified_at = $m.modified_at; digest = $m.digest; details = $m.details; capabilities = $m.capabilities }
} catch { $results.tags_error = $_.Exception.Message }
foreach ($keyName in @("name", "model")) {
  try {
    $show = PostJson "/api/show" @{ $keyName = $Model }
    $results.show = @{ request_key_used = $keyName; keys = @($show.PSObject.Properties.Name); model_info = $show.model_info; capabilities = $show.capabilities; details = $show.details }
    break
  } catch { $results."show_error_$keyName" = $_.Exception.Message }
}

# 3. Endpoint shapes
$sample = "The quick brown fox jumps over the lazy dog near the river bank."
try { $e1 = EmbedApi $sample; $results.api_embed = @{ ok = $true; keys = $e1.keys; raw_model = $e1.raw_model; dimension = $e1.vector.Count } } catch { $results.api_embed = @{ ok = $false; error = $_.Exception.Message } }
try {
  $r = PostJson "/v1/embeddings" @{ model = $Model; input = $sample }
  $results.openai_embeddings = @{ ok = $true; keys = @($r.PSObject.Properties.Name); data0_keys = @($r.data[0].PSObject.Properties.Name); dimension = @($r.data[0].embedding).Count; model_field = $r.model }
} catch { $results.openai_embeddings = @{ ok = $false; error = $_.Exception.Message } }

# 4. Prefix behavior
try {
  $vNone = (EmbedApi $sample).vector
  $vDoc = (EmbedApi ("search_document: " + $sample)).vector
  $vQ = (EmbedApi ("search_query: " + $sample)).vector
  $results.prefix = @{
    dim_none = $vNone.Count; dim_doc = $vDoc.Count; dim_query = $vQ.Count
    cosine_none_vs_doc = [Math]::Round((Cosine $vNone $vDoc), 6)
    cosine_none_vs_query = [Math]::Round((Cosine $vNone $vQ), 6)
    cosine_doc_vs_query = [Math]::Round((Cosine $vDoc $vQ), 6)
  }
} catch { $results.prefix_error = $_.Exception.Message }

# 5. Validity
try {
  $v = (EmbedApi $sample).vector
  $bad = 0; foreach ($x in $v) { if ([double]::IsNaN($x) -or [double]::IsInfinity($x)) { $bad++ } }
  $results.validity = @{ dimension = $v.Count; nonfinite_count = $bad; norm = [Math]::Round((Norm $v), 6); first3 = @($v[0..2]) }
} catch { $results.validity_error = $_.Exception.Message }

# 6. Repeatability
try {
  $r1 = (EmbedApi $sample).vector; $r2 = (EmbedApi $sample).vector; $r3 = (EmbedApi $sample).vector
  $maxAbs = 0.0
  foreach ($pair in @(@($r1,$r2), @($r1,$r3), @($r2,$r3))) {
    for ($i = 0; $i -lt $pair[0].Count; $i++) { $d = [Math]::Abs($pair[0][$i] - $pair[1][$i]); if ($d -gt $maxAbs) { $maxAbs = $d } }
  }
  $results.repeatability = @{ runs = 3; max_abs_element_deviation = $maxAbs; identical = ($maxAbs -eq 0) }
} catch { $results.repeatability_error = $_.Exception.Message }

# 7. Latency (model already warm from calls above)
try {
  $sent = "The harbour master recorded tide heights in a leather notebook every morning before sunrise, noting wind direction, barometric pressure, and the condition of the mooring lines along the north quay. "
  $doc = ""
  while (($doc -split "\s+").Count -lt 200) { $doc += $sent }
  $results.latency_doc_words = ($doc -split "\s+").Count
  $docTimes = @()
  for ($i = 0; $i -lt 10; $i++) { $sw = [System.Diagnostics.Stopwatch]::StartNew(); $null = EmbedApi $doc; $sw.Stop(); $docTimes += $sw.Elapsed.TotalMilliseconds }
  $results.latency_doc = Stats $docTimes
  $queryTimes = @()
  for ($i = 0; $i -lt 10; $i++) { $sw = [System.Diagnostics.Stopwatch]::StartNew(); $null = EmbedApi "when is the tide highest tomorrow morning?" ; $sw.Stop(); $queryTimes += $sw.Elapsed.TotalMilliseconds }
  $results.latency_query = Stats $queryTimes
} catch { $results.latency_error = $_.Exception.Message }

$results | ConvertTo-Json -Depth 8 | Set-Content -Path $OutFile -Encoding utf8
Write-Host "=== P7C verification summary ==="
Write-Host "version: $($results.version)"
Write-Host "tags present: $($results.tags.present) size $($results.tags.size_bytes) modified $($results.tags.modified_at)"
Write-Host "tags details: $($results.tags.details | ConvertTo-Json -Compress)"
Write-Host "show key used: $($results.show.request_key_used) capabilities: $($results.show.capabilities -join ',')"
Write-Host "show model_info:`n$($results.show.model_info | ConvertTo-Json -Compress)"
Write-Host "api/embed ok: $($results.api_embed.ok) dim $($results.api_embed.dimension) keys $($results.api_embed.keys -join ',')"
Write-Host "v1/embeddings ok: $($results.openai_embeddings.ok) dim $($results.openai_embeddings.dimension) keys $($results.openai_embeddings.keys -join ',')"
if ($results.prefix) { Write-Host "prefix cosines none-doc $($results.prefix.cosine_none_vs_doc) none-query $($results.prefix.cosine_none_vs_query) doc-query $($results.prefix.cosine_doc_vs_query)" }
if ($results.validity) { Write-Host "validity dim $($results.validity.dimension) nonfinite $($results.validity.nonfinite_count) norm $($results.validity.norm)" }
if ($results.repeatability) { Write-Host "repeatability max_abs_dev $($results.repeatability.max_abs_element_deviation) identical $($results.repeatability.identical)" }
if ($results.latency_doc) { Write-Host "latency doc ($($results.latency_doc_words) words) mean $($results.latency_doc.mean_ms) max $($results.latency_doc.max_ms) samples $($results.latency_doc.samples_ms -join ', ')" }
if ($results.latency_query) { Write-Host "latency query mean $($results.latency_query.mean_ms) max $($results.latency_query.max_ms) samples $($results.latency_query.samples_ms -join ', ')" }
Write-Host "full JSON: $OutFile"
