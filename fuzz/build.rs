// 2026-09-17：sql_parse_fuzz / filter_parse_fuzz 非确定性 ASan 崩溃修复。
// 根因：fuzz 输入触发 sqlparser/serde_json 深递归时，stacker::grow 切换
// Windows fiber 扩栈，ASan 插桩下 fiber 切换报 stack-buffer-overflow/
// underflow（READ/WRITE 328B，crash 与具体输入无关，单跑不复现）。
// 修法：主线程栈 reserve 调到 64MB（commit 按需，无实占代价），递归
// 深度远达不到 stacker 的 grow 阈值 → 永不触发 fiber 切换。
// 走 build.rs link-arg 而非 .cargo/config rustflags：cargo-fuzz 自己设
// RUSTFLAGS（-Zsanitizer），config rustflags 会被整体忽略。
fn main() {
    // /STACK:reserve[,commit] — MSVC link.exe；64MB = 0x4000000
    println!("cargo:rustc-link-arg-bins=/STACK:67108864");
}
