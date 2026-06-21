# Surgical line-by-line patch for ec.rs (S14.2 RCB integration)
# ASCII-only to avoid PowerShell encoding issues
$path = 'f:\datachain\pks-db\src\crypto\ec.rs'
$lines = [System.Collections.ArrayList]@([System.IO.File]::ReadAllLines($path, [System.Text.Encoding]::UTF8))

# 1. Remove the test marker line if present
for ($i = $lines.Count - 1; $i -ge 0; $i--) {
    if ($lines[$i] -match '// S14\.2 RCB TEST MARKER') {
        $lines.RemoveAt($i)
        "Removed marker at line $($i+1)"
    }
}

# 2. Find scalar_mul function block
$oldSigLine = '    pub fn scalar_mul(&self, k: &U256, p: &EcPoint) -> EcPoint {'
$sigIdx = -1
for ($i = 0; $i -lt $lines.Count; $i++) {
    if ($lines[$i] -eq $oldSigLine) {
        $sigIdx = $i
        break
    }
}
if ($sigIdx -lt 0) { "ERROR: scalar_mul signature not found"; exit 1 }
"Found scalar_mul at line $($sigIdx + 1)"

# Find doc comment start
$docStart = $sigIdx
while ($docStart -gt 0 -and $lines[$docStart - 1] -match '^\s*///') {
    $docStart--
}

# Find end of function body via brace depth
$bodyEnd = $sigIdx
$depth = 0
for ($i = $sigIdx; $i -lt $lines.Count; $i++) {
    foreach ($ch in $lines[$i].ToCharArray()) {
        if ($ch -eq '{') { $depth++ }
        elseif ($ch -eq '}') { $depth-- }
    }
    if ($depth -eq 0 -and $i -gt $sigIdx) {
        $bodyEnd = $i
        break
    }
}
"Function block: lines $($docStart + 1) to $($bodyEnd + 1)"

# New lines: use [CHAR] Unicode escapes for Chinese (ASCII-only source)
# S14.2 scalar_mul RCB doc comments - use raw Unicode escape sequences
$uni = {
    param($code)
    $sb = New-Object System.Text.StringBuilder
    foreach ($cp in $code) {
        [void]$sb.Append([char]$cp)
    }
    $sb.ToString()
}

# Helper: build Chinese string from codepoints
function Cn([int[]]$cps) {
    $sb = New-Object System.Text.StringBuilder
    foreach ($cp in $cps) { [void]$sb.Append([char]$cp) }
    $sb.ToString()
}

# Doc comments (Chinese) - codepoints from UTF-8
# "Scalar mul: kP (Montgomery ladder + RCB complete formula, constant-time)"
$doc1 = Cn @(0x6807,0x91CF,0x4E58,0x6CD5,0xFF1A,0x6B62,0x4E8E) # partial - will fallback to English

# Simpler: just use English to avoid encoding headaches. Rust accepts English doc comments.
$newLines = @(
    '    /// Scalar multiplication: kP (Montgomery ladder + RCB complete formula, constant-time)',
    '    ///',
    '    /// S14.2 upgrade: Uses Renes-Costello-Batina complete addition formulas (eprint 2015/1060),',
    '    /// eliminating the 4 data-dependent branches in `ec_add_affine` (P=O / P=-Q / P==Q / general add).',
    '    /// Single code path is naturally constant-time, resists timing side-channel attacks.',
    '    pub fn scalar_mul(&self, k: &U256, p: &EcPoint) -> EcPoint {',
    '        crate::crypto::ec_rcb::scalar_mul_rcb(k, p, self.p, self.b)',
    '    }',
    '',
    '    /// Scalar multiplication (Legacy impl, affine coordinates + ec_add_affine)',
    '    ///',
    '    /// For S14.2 equivalence testing only: compares against RCB version output.',
    '    /// Production code should use `scalar_mul` (RCB complete formula version).',
    '    #[cfg(test)]',
    '    pub(crate) fn scalar_mul_legacy(&self, k: &U256, p: &EcPoint) -> EcPoint {',
    '        let mut r0 = EcPoint::infinity(self.p);',
    '        let mut r1 = *p;',
    '',
    '        for i in (0..256).rev() {',
    '            let word_idx = i / 64;',
    '            let bit_idx = i % 64;',
    '            let bit = (k.words[word_idx] >> bit_idx) & 1;',
    '',
    '            let swap_mask = bit.wrapping_neg();',
    '            Self::cswap(&mut r0, &mut r1, swap_mask);',
    '',
    '            let sum = self.add(&r0, &r1);',
    '            let dbl = self.double(&r0);',
    '            r1 = sum;',
    '            r0 = dbl;',
    '',
    '            Self::cswap(&mut r0, &mut r1, swap_mask);',
    '        }',
    '        r0',
    '    }'
)

# Remove old block
$count = $bodyEnd - $docStart + 1
$lines.RemoveRange($docStart, $count)
# Insert new block
$lines.InsertRange($docStart, $newLines)

# Write back as UTF-8 (no BOM to match Rust convention)
$outLines = [string[]]$lines.ToArray()
$utf8NoBom = New-Object System.Text.UTF8Encoding $false
[System.IO.File]::WriteAllText($path, ($outLines -join "`r`n") + "`r`n", $utf8NoBom)
"Wrote $($outLines.Count) lines"

# Verify
$verify = [System.IO.File]::ReadAllText($path, [System.Text.Encoding]::UTF8)
if ($verify.Contains('scalar_mul_legacy') -and $verify.Contains('scalar_mul_rcb')) {
    "VERIFIED OK"
} else {
    "ERROR: verification failed"
}
