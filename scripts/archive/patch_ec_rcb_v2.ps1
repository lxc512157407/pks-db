# Surgical line-by-line patch for ec.rs (S14.2 RCB integration)
$path = 'f:\datachain\pks-db\src\crypto\ec.rs'
$lines = [System.Collections.ArrayList]@([System.IO.File]::ReadAllLines($path, [System.Text.Encoding]::UTF8))

# 1. Remove the test marker line if present
for ($i = $lines.Count - 1; $i -ge 0; $i--) {
    if ($lines[$i] -match '// S14\.2 RCB TEST MARKER') {
        $lines.RemoveAt($i)
        "Removed marker at line $($i+1)"
    }
}

# Re-read indices after marker removal
$content = ($lines -join "`n")

# 2. Replace the scalar_mul doc block + body with RCB version
# Build the old block as a single string using here-string with explicit pipe input
$oldSigLine = '    pub fn scalar_mul(&self, k: &U256, p: &EcPoint) -> EcPoint {'
$sigIdx = -1
for ($i = 0; $i -lt $lines.Count; $i++) {
    if ($lines[$i] -eq $oldSigLine) {
        $sigIdx = $i
        break
    }
}

if ($sigIdx -lt 0) {
    "ERROR: scalar_mul signature not found"
    exit 1
}

"Found scalar_mul at line $($sigIdx + 1)"

# Find the doc comment start (search backward for ///)
$docStart = $sigIdx
while ($docStart -gt 0 -and $lines[$docStart - 1] -match '^\s*///') {
    $docStart--
}
# Find the end of the function body (closing brace at column 4)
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
"Function block: lines $($docStart + 1) to $($bodyEnd + 1) ($($bodyEnd - $docStart + 1) lines)"

# Build new content
$newLines = @(
    '    /// 标量乘法：kP（Montgomery ladder + RCB 完备公式，常量时间）',
    '    ///',
    '    /// **S14.2 升级**：改用 Renes-Costello-Batina 完备加法公式（eprint 2015/1060），',
    '    /// 消除原 `ec_add_affine` 中的 4 个数据依赖分支（无穷远点 / P==-Q / P==Q / 一般加）。',
    '    /// 单一代码路径天然常量时间，可抵御时序侧信道攻击。',
    '    ///',
    '    /// 安全特性：',
    '    /// - RCB 完备公式在 P=O / P=-Q / P=Q / 一般加 四种情况下行为一致',
    '    /// - Montgomery ladder 配合无分支 cswap 消除标量比特泄露',
    '    /// - 全程在射影坐标下运算，仅最后做一次域逆（to_affine）',
    '    ///',
    '    /// 参考：eprint 2015/1060 Algorithm 4/6（a=-3 特化版）',
    '    pub fn scalar_mul(&self, k: &U256, p: &EcPoint) -> EcPoint {',
    '        crate::crypto::ec_rcb::scalar_mul_rcb(k, p, self.p, self.b)',
    '    }',
    '',
    '    /// 标量乘法（Legacy 实现，仿射坐标 + ec_add_affine）',
    '    ///',
    '    /// 仅供 S14.2 等价性测试使用：对照 RCB 版本的输出是否一致。',
    '    /// 生产代码应使用 `scalar_mul`（RCB 完备公式版本）。',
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
    '            // 无分支 conditional swap：bit==1 时交换 r0 和 r1',
    '            let swap_mask = bit.wrapping_neg();',
    '            Self::cswap(&mut r0, &mut r1, swap_mask);',
    '',
    '            // 无条件执行：R1 = R0 + R1，R0 = 2 * R0',
    '            let sum = self.add(&r0, &r1);',
    '            let dbl = self.double(&r0);',
    '            r1 = sum;',
    '            r0 = dbl;',
    '',
    '            // 恢复 swap',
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

# Write back with UTF-8 BOM (matches Rust convention)
$outLines = [string[]]$lines.ToArray()
[System.IO.File]::WriteAllLines($path, $outLines, (New-Object System.Text.UTF8Encoding $true))
"Wrote $($outLines.Count) lines to $path"

# Verify
$verify = [System.IO.File]::ReadAllText($path, [System.Text.Encoding]::UTF8)
if ($verify.Contains('scalar_mul_legacy') -and $verify.Contains('scalar_mul_rcb')) {
    "VERIFIED: scalar_mul_legacy and scalar_mul_rcb present"
} else {
    "ERROR: verification failed"
}
