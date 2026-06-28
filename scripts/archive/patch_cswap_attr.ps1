# Add #[cfg(test)] to cswap to silence dead_code warning
$path = 'f:\datachain\pks-db\src\crypto\ec.rs'
$lines = [System.Collections.ArrayList]@([System.IO.File]::ReadAllLines($path, [System.Text.Encoding]::UTF8))

for ($i = 0; $i -lt $lines.Count; $i++) {
    if ($lines[$i] -match '^\s+fn cswap\(a: &mut EcPoint') {
        # Insert #[cfg(test)] attribute above this line
        $indent = ($lines[$i] -replace '^(\s+).*', '$1')
        $lines.Insert($i, "$indent#=[cfg(test)]".Replace('#=', '#'))
        "Added #[cfg(test)] before cswap at line $($i+1)"
        break
    }
}

$utf8NoBom = New-Object System.Text.UTF8Encoding $false
$outText = ($lines -join "`r`n") + "`r`n"
[System.IO.File]::WriteAllText($path, $outText, $utf8NoBom)
"Wrote $($lines.Count) lines"
