# 任务：为 PKS-DB 项目批量生成异常值测试和边界值测试（铁律 29 阶段 2 深度加固） 
  
  ## 项目信息 
  - 项目根目录：f:\datachain\pks-db 
  - 测试进度跟踪：tests/test-willing.md 
  - 技术栈：纯 Rust，对标 TiKV / RustCrypto / ring 的测试质量 
  
  ## 强制前置（按顺序执行，不可跳过） 
  1. 第一步：调用 Skill 工具加载 `pks-db-rules`（项目铁律强制） 
  2. 第二步：调用 Skill 工具加载 `test-quality-hardening`（深度加固技能） 
  3. 第三步：读取 Cargo.toml 的 [dev-dependencies] 确认可用库（proptest/rstest/pretty_assertions/tempfile/loom 已确认齐全） 
  
  ## 任务目标 
  为项目所有源文件（src/ 下 500+ 文件）补充**异常值测试**和**边界值测试**。项目已有大量覆盖率测试（阶段 1），本次是阶段 2 深度加固，聚焦 test-quality-hardening 技能的： 
  - **步骤 B：补关键边界盲区**（0/1/MAX/MIN/空/溢出/超界/除零） 
  - **步骤 G：补错误路径深度断言**（每条 Err 分支 + 错误类型 + 关键消息） 
  
  ## 执行优先级（铁律 29 模块路由） 
  按以下顺序分批并行处理（用 Task 工具并行派遣 subagent）： 
  
  | 批次 | 模块 | 优先级 | 理由 | 
  |------|------|--------|------| 
  | 1 | src/protocol/*（解析器/校验器） | 最高 | 攻击面入口，必走边界+异常 | 
  | 2 | src/crypto/*（field/big_int/sm2/sm3/sm4/sm9） | 高 | 密码学 bug 代价最高 | 
  | 3 | src/storage/* 核心数据结构（bitmap/zone_map/codec/bloom） | 高 | 数据完整性 | 
  | 4 | src/config/* 配置加载 | 中 | 边界值（version/缺字段/非法TOML） | 
  | 5 | src/executor/* 关键操作 | 中 | CRUD 边界 | 
  | 6 | src/cache/* / src/mcp/* 等其他 | 低 | 补盲区 | 
  
  ## 执行规范（铁律强制） 
  1. **测试位置**：集成测试统一放 `tests/<module>_boundary_tests.rs`（铁律 16） 
  2. **AAA 三段式**：每个测试分 Arrange-Act-Assert，空行分隔（铁律 17） 
  3. **命名规范**：`<被测对象>_<预期行为>_<条件>`，禁止 `test_xxx` 前缀（铁律 17） 
  4. **断言精度**：`assert_eq!` 或带消息的 `assert!`，禁止裸 `assert!(true)` 和 `assert!(is_ok())`（铁律 17） 
  5. **边界必测清单**： 
     - 数学运算：0、1、MAX、MIN、溢出回绕、除零、inv_mod(0) 
     - 集合/索引：空集合、单元素、首元素、末元素、超界索引 
     - 字符串解析：空串、1字符、最大长度+1、非UTF-8、含NUL 
     - 配置加载：缺字段、version=0/MAX、非法TOML、类型不匹配 
     - 位运算：bit 0、bit 63、跨word边界、最大位+1 
  6. **错误路径断言**：每个返回 Result 的 pub fn，每条 Err 分支必须有测试，断言包含**错误类型 + 关键消息** 
  7. **避免重复**：≥3 处相似测试用 rstest 参数化或表驱动（铁律 22） 
  8. **验证落盘**：修改现有文件后必须用 PowerShell 直读磁盘验证（铁律 26） 
  
  ## 输出要求 
  - 每个模块生成独立测试文件，命名 `<module>_boundary_tests.rs` 或 `<module>_exception_tests.rs` 
  - 每个测试函数必须有 `///` doc 注释说明验证意图 
  - 完成后在 tests/test-willing.md 对应行更新状态，标注"阶段 2 边界+异常 已补充" 
  - 每批完成后运行 `cargo check --lib` 和 `cargo test --lib <module>` 验证 
  
  ## 执行方式 
  - 用 TodoWrite 管理批次进度 
  - 用 Task 工具并行派遣多个 subagent（每批一个，subagent_type=general_purpose_task） 
  - 提供给 subagent 的任务描述必须包含：目标文件路径、源码关键 API、边界清单、测试规范 
  - 终端策略：最多 5 个终端，全满时做非终端任务，不干等 
  
  开始执行第一步：调用 pks-db-rules 技能。# 任务：为 PKS-DB 项目批量生成异常值测试和边界值测试（铁律 29 阶段 2 深度加固） 
  
  ## 项目信息 
  - 项目根目录：f:\datachain\pks-db 
  - 测试进度跟踪：tests/test-willing.md 
  - 技术栈：纯 Rust，对标 TiKV / RustCrypto / ring 的测试质量 
  
  ## 强制前置（按顺序执行，不可跳过） 
  1. 第一步：调用 Skill 工具加载 `pks-db-rules`（项目铁律强制） 
  2. 第二步：调用 Skill 工具加载 `test-quality-hardening`（深度加固技能） 
  3. 第三步：读取 Cargo.toml 的 [dev-dependencies] 确认可用库（proptest/rstest/pretty_assertions/tempfile/loom 已确认齐全） 
  
  ## 任务目标 
  为项目所有源文件（src/ 下 500+ 文件）补充**异常值测试**和**边界值测试**。项目已有大量覆盖率测试（阶段 1），本次是阶段 2 深度加固，聚焦 test-quality-hardening 技能的： 
  - **步骤 B：补关键边界盲区**（0/1/MAX/MIN/空/溢出/超界/除零） 
  - **步骤 G：补错误路径深度断言**（每条 Err 分支 + 错误类型 + 关键消息） 
  
  ## 执行优先级（铁律 29 模块路由） 
  按以下顺序分批并行处理（用 Task 工具并行派遣 subagent）： 
  
  | 批次 | 模块 | 优先级 | 理由 | 
  |------|------|--------|------| 
  | 1 | src/protocol/*（解析器/校验器） | 最高 | 攻击面入口，必走边界+异常 | 
  | 2 | src/crypto/*（field/big_int/sm2/sm3/sm4/sm9） | 高 | 密码学 bug 代价最高 | 
  | 3 | src/storage/* 核心数据结构（bitmap/zone_map/codec/bloom） | 高 | 数据完整性 | 
  | 4 | src/config/* 配置加载 | 中 | 边界值（version/缺字段/非法TOML） | 
  | 5 | src/executor/* 关键操作 | 中 | CRUD 边界 | 
  | 6 | src/cache/* / src/mcp/* 等其他 | 低 | 补盲区 | 
  
  ## 执行规范（铁律强制） 
  1. **测试位置**：集成测试统一放 `tests/<module>_boundary_tests.rs`（铁律 16） 
  2. **AAA 三段式**：每个测试分 Arrange-Act-Assert，空行分隔（铁律 17） 
  3. **命名规范**：`<被测对象>_<预期行为>_<条件>`，禁止 `test_xxx` 前缀（铁律 17） 
  4. **断言精度**：`assert_eq!` 或带消息的 `assert!`，禁止裸 `assert!(true)` 和 `assert!(is_ok())`（铁律 17） 
  5. **边界必测清单**： 
     - 数学运算：0、1、MAX、MIN、溢出回绕、除零、inv_mod(0) 
     - 集合/索引：空集合、单元素、首元素、末元素、超界索引 
     - 字符串解析：空串、1字符、最大长度+1、非UTF-8、含NUL 
     - 配置加载：缺字段、version=0/MAX、非法TOML、类型不匹配 
     - 位运算：bit 0、bit 63、跨word边界、最大位+1 
  6. **错误路径断言**：每个返回 Result 的 pub fn，每条 Err 分支必须有测试，断言包含**错误类型 + 关键消息** 
  7. **避免重复**：≥3 处相似测试用 rstest 参数化或表驱动（铁律 22） 
  8. **验证落盘**：修改现有文件后必须用 PowerShell 直读磁盘验证（铁律 26） 
  
  ## 输出要求 
  - 每个模块生成独立测试文件，命名 `<module>_boundary_tests.rs` 或 `<module>_exception_tests.rs` 
  - 每个测试函数必须有 `///` doc 注释说明验证意图 
  - 完成后在 tests/test-willing.md 对应行更新状态，标注"阶段 2 边界+异常 已补充" 
  - 每批完成后运行 `cargo check --lib` 和 `cargo test --lib <module>` 验证 
  
  ## 执行方式 
  - 用 TodoWrite 管理批次进度 
  - 用 Task 工具并行派遣多个 subagent（每批一个，subagent_type=general_purpose_task） 
  - 提供给 subagent 的任务描述必须包含：目标文件路径、源码关键 API、边界清单、测试规范 
  - 终端策略：最多 5 个终端，全满时做非终端任务，不干等 
  
  开始执行第一步：调用 pks-db-rules 技能。