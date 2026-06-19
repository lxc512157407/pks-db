$base = 'f:\datachain\pks-db\src\storage\vector'
$files = @(
    'vector_stream.rs',
    'vector_stream_helpers.rs',
    'watermark.rs',
    'watermark_helpers.rs',
    'hnsw\search_adaptive.rs',
    'hnsw\search_adaptive_helpers.rs',
    'litune\q_learning.rs',
    'litune\q_learning_helpers.rs',
    'svfusion\engine.rs',
    'svfusion\engine_helpers.rs'
)
foreach ($f in $files) {
    $p = Join-Path $base $f
    if (Test-Path $p) {
        $c = (Get-Content $p).Count
        Write-Output "$f : $c lines"
    } else {
        Write-Output "$f : NOT FOUND"
    }
}
