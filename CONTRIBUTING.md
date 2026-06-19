# Contributing to PKS-DB

感谢你对 PKS-DB 的贡献兴趣！

## 开发环境

1. 安装 [Rust](https://rustup.rs/)（版本由 `rust-toolchain.toml` 锁定）
2. Clone 仓库：`git clone https://github.com/pks-db/pks-db.git`
3. 编译检查：`cargo check --all-targets`
4. 运行测试：`cargo test --all-targets`

## 代码规范（14 条铁律）

| 规则 | 说明 |
|------|------|
| 文件长度 | 所有 `.rs` 文件 ≤ 300 行（测试文件 ≤ 500 行） |
| 函数长度 | 所有函数 ≤ 30 行 |
| 错误处理 | 使用 `PksResult<T>`，禁止 `unwrap()`/`panic!()` |
| 禁止重复造轮子 | 实现新功能前先搜索是否已有实现 |
| DSQP 协议优先 | 接口层 TOML，操作层 bincode |
| 二进制优先 | 内部数据尽量用二进制格式 |
| 注释规范 | 公开 API 必须有文档注释 |
| 修改前备份 | 仅限源码，重命名为 `.back` |
| 拆分后验证 | 拆分文件后必须 `cargo check --lib` 通过 |
| 写后验证持久化 | 数据写入操作必须验证落盘 |
| 上帝视角全局修复 | 修复问题时检查所有相关位置 |
| 真正修复问题 | 禁止掩饰性修复 |
| 审计报告诚实 | 不隐瞒已知问题 |
| 智能适配器模式 | 外部极简，内部智能 |

## 提交规范

使用 [Conventional Commits](https://www.conventionalcommits.org/) 格式：

```
feat: 新增向量搜索支持 IVF-PQ 引擎
fix: 修复 SM2 签名重试逻辑
refactor: 拆分 executor/mod.rs 到子模块
test: 补充 tokenizer 模块测试
docs: 更新 CONTRIBUTING.md
```

## PR 流程

1. Fork 仓库
2. 创建分支：`git checkout -b feat/your-feature`
3. 提交代码：`git commit -m "feat: your feature"`
4. 推送分支：`git push origin feat/your-feature`
5. 创建 Pull Request

## 测试要求

- 新增功能必须附带测试
- 修复 Bug 必须附带回归测试
- 运行 `cargo test --all-targets` 确保全部通过
- 运行 `cargo clippy --all-targets -- -D warnings` 确保零 warning

## 文件长度检查

```powershell
Get-ChildItem -Path src -Filter *.rs -Recurse | ForEach-Object {
    $lines = (Get-Content $_.FullName).Count
    if ($lines -gt 300) {
        Write-Host "$($_.FullName): $lines lines"
    }
}
```
