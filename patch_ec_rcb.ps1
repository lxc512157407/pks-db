# Patch ec.rs to integrate RCB scalar_mul (S14.2)
$path = 'f:\datachain\pks-db\src\crypto\ec.rs'
$content = [System.IO.File]::ReadAllText($path)

# Find the scalar_mul function block by signature and replace its body
$oldBlock = @"
    /// 标量乘法：kP（Montgomery ladder，常量时间执行）
    ///
    /// H45 修复：使用无分支 Montgomery ladder，
    /// 每次迭代无条件执行 1 次 add + 1 次 double，
    /// 通过前后两次无分支 conditional swap 消除时序差异。
    pub fn scalar_mul(&self, k: &U256, p: &EcPoint) -> EcPoint {
        let mut r0 = EcPoint::infinity(self.p);
        let mut r1 = *p;

        for i in (0..256).rev() {
            let word_idx = i / 64;
            let bit_idx = i % 64;
            let bit = (k.words[word_idx] >> bit_idx) & 1;

            // 无分支 conditional swap：bit==1 时交换 r0 和 r1
            let swap_mask = bit.wrapping_neg();
            Self::cswap(&mut r0, &mut r1, swap_mask);

            // 无条件执行：R1 = R0 + R1，R0 = 2 * R0
            let sum = self.add(&r0, &r1);
            let dbl = self.double(&r0);
            r1 = sum;
            r0 = dbl;

            // 恢复 swap
            Self::cswap(&mut r0, &mut r1, swap_mask);
        }
        r0
    }
"@

$newBlock = @"
    /// 标量乘法：kP（Montgomery ladder + RCB 完备公式，常量时间）
    ///
    /// **S14.2 升级**：改用 Renes-Costello-Batina 完备加法公式（eprint 2015/1060），
    /// 消除原 `ec_add_affine` 中的 4 个数据依赖分支（无穷远点 / P==-Q / P==Q / 一般加）。
    /// 单一代码路径天然常量时间，可抵御时序侧信道攻击。
    pub fn scalar_mul(&self, k: &U256, p: &EcPoint) -> EcPoint {
        crate::crypto::ec_rcb::scalar_mul_rcb(k, p, self.p, self.b)
    }

    /// 标量乘法（Legacy 实现，仿射坐标 + ec_add_affine）
    ///
    /// 仅供 S14.2 等价性测试使用：对照 RCB 版本的输出是否一致。
    /// 生产代码应使用 `scalar_mul`（RCB 完备公式版本）。
    #[cfg(test)]
    pub(crate) fn scalar_mul_legacy(&self, k: &U256, p: &EcPoint) -> EcPoint {
        let mut r0 = EcPoint::infinity(self.p);
        let mut r1 = *p;

        for i in (0..256).rev() {
            let word_idx = i / 64;
            let bit_idx = i % 64;
            let bit = (k.words[word_idx] >> bit_idx) & 1;

            // 无分支 conditional swap：bit==1 时交换 r0 和 r1
            let swap_mask = bit.wrapping_neg();
            Self::cswap(&mut r0, &mut r1, swap_mask);

            // 无条件执行：R1 = R0 + R1，R0 = 2 * R0
            let sum = self.add(&r0, &r1);
            let dbl = self.double(&r0);
            r1 = sum;
            r0 = dbl;

            // 恢复 swap
            Self::cswap(&mut r0, &mut r1, swap_mask);
        }
        r0
    }
"@

# Normalize line endings for matching
$contentLf = $content -replace "`r`n", "`n"
$oldBlockLf = $oldBlock -replace "`r`n", "`n"
$newBlockLf = $newBlock -replace "`r`n", "`n"

if ($contentLf.Contains($oldBlockLf)) {
    $patched = $contentLf.Replace($oldBlockLf, $newBlockLf)
    # Convert back to CRLF for Windows
    $patchedCrlf = $patched -replace "`n", "`r`n"
    [System.IO.File]::WriteAllText($path, $patchedCrlf)
    "PATCH APPLIED: scalar_mul now delegates to RCB"
} else {
    "ERROR: old block not found"
}
