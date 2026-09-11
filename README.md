# PADA — Rust 编程作业诊断 Agent

PADA（Programming Assignment Diagnostic Agent）是一个面向编程学习的 Rust CLI。它结合编译器错误、测试结果和可选的大模型分析，用分层提示帮助学习者理解代码为什么出错，以及需要补充哪些 Rust 知识。

PADA 默认引导用户自行修改代码；只有最高提示等级才提供参考方案。

> **平台兼容性：** 当前版本主要在 Linux/WSL2 环境中开发和验证，并非只能在 WSL2 中运行。macOS 和原生 Windows 尚未经过完整兼容性测试；部分终端取消和子进程管理行为可能存在差异。Windows 用户目前优先推荐使用 WSL2。

## 安装

安装前请准备稳定版 Rust 工具链，并确认 `cargo` 和 `rustc` 可用：

```bash
rustc --version
cargo --version
```

克隆仓库后，可在项目根目录构建发布版本：

```bash
cargo build --release
./target/release/pada --help
```

也可以安装到 Cargo 的二进制目录：

```bash
cargo install --path . --force
pada --help
```

## 快速开始

仓库在 `examples/` 中提供了一组可直接诊断的测试用例：

- `reading_group_problem.md` 是一个中等难度的阅读积分与借阅统计题目；
- `reading_group_student.rs` 是对应的学生提交，其中故意保留了模式匹配、类型系统、可变借用和迭代器使用等多类编译错误。

在项目根目录执行：

```bash
pada diagnose \
  --problem examples/reading_group_problem.md \
  --code examples/reading_group_student.rs
```

PADA 会编译这份有意写错的示例代码并显示 Level 1 诊断。该示例仅用于体验和测试诊断流程，不是一份可以直接编译的参考答案。在交互终端中，可以逐步请求更多提示，并在修改代码后重新检查：

```text
pada[1]> next
pada[2]> hint 3
pada[3]> recheck
```

诊断 Cargo 项目时，将 `--code` 换成包含 `Cargo.toml` 的项目目录：

```bash
pada diagnose --problem problem.md --project ./student_project
```

如果只需要执行一次并退出：

```bash
pada diagnose \
  --problem examples/reading_group_problem.md \
  --code examples/reading_group_student.rs \
  --no-interactive
```

## 核心功能

- 诊断 Rust 单文件和 Cargo 多文件项目
- 解析 rustc/Cargo 错误位置、错误码及帮助信息
- 对错误分类并映射相关 Rust 知识点
- 运行 Cargo 原生测试和 stdin/stdout JSON 测试
- 提供五级教学提示，支持修改后的多轮重新诊断
- `recheck` 展示已解决、新出现、仍存在的问题及测试状态变化
- 可选接入 OpenAI Chat Completions 兼容模型，增强提示并生成边界测试
- 导出 Markdown 报告，保存、恢复和回放诊断会话
- 记录 Token 与成本，支持会话预算和跨会话预算
- 为长任务显示阶段进度，并支持协作式取消
- 隔离学生代码并限制内存、进程数、运行时间和输出大小

基础编译、测试、分类和提示不依赖模型；未配置模型时仍可正常使用。

## 使用方法

### 提交与测试

`--problem` 接收 UTF-8 题目文本，通常为 Markdown。`--code` 与 `--project` 必须且只能提供一个：

```bash
# Rust 单文件
pada diagnose --problem problem.md --code student.rs

# Cargo 项目
pada diagnose --problem problem.md --project ./student_project
```

可通过 `--tests`（或 `--test`）传入 JSON 测试。每项包含名称、标准输入和期望输出：

```json
[
  {
    "name": "normal_case",
    "input": "1 2 3\n",
    "expected_output": "6"
  }
]
```

```bash
pada diagnose \
  --problem problem.md \
  --code main.rs \
  --tests tests.json
```

程序需要正常退出，且 stdout 去除首尾空白后与 `expected_output` 完全一致。Cargo 多二进制项目运行外部测试时，还需用 `--bin <名称>` 指定目标；纯库项目只能运行自身的 Cargo 测试。

### 五级提示

| 等级 | 提示内容 |
|---|---|
| 1 | 错误类别 |
| 2 | 错误位置 |
| 3 | 相关知识点 |
| 4 | 修改方向 |
| 5 | 参考方案 |

使用 `--hint <1-5>` 指定初始等级：

```bash
pada diagnose --problem problem.md --code main.rs --hint 3
```

### 导师模式

常用交互命令如下；命令前的反斜杠可以省略。

| 命令 | 作用 |
|---|---|
| `next` / `hint [1-5]` | 升级提示或切换提示等级 |
| `ask [问题]` | 在 hint 3/4/5 后进入对话模式，围绕当前错误自由提问；模型只解释和引导，不提供直接修改方法 |
| `recheck` | 重新读取修改后的代码，诊断并展示与上一轮的差异 |
| `show` | 再次显示当前报告 |
| `test <文件.json>` | 更换外部测试并重新诊断 |
| `case` | 使用模型生成边界测试 |
| `effort [模式]` | 查看或切换诊断深度 |
| `usage` | 查看本次会话的 Token 与成本 |
| `config` | 配置或切换模型 profile |
| `save <文件名>` | 导出当前会话 |
| `help` / `?` | 查看完整命令帮助 |
| `exit` / `quit` | 保存状态并退出 |

### 诊断深度

`--effort` 支持 `auto`、`low`、`medium`、`high`、`xhigh` 和 `max`，默认使用 `medium`。等级越高，模型可获得的相关源码越多，并可能增加验证次数；`low` 会跳过测试。

```bash
pada diagnose \
  --problem problem.md \
  --code main.rs \
  --effort high
```

### 模型配置

模型仅用于语义增强和测试生成。可以在导师模式输入 `config` 完成配置，也可以编辑数据目录中的 `config.toml`：

```toml
active_profile = "local"

[profiles.local]
endpoint = "http://localhost:11434"
api_key = ""
model_name = "qwen2.5-coder"
context_length = 32768
reasoning = false
input_price = 0.0
output_price = 0.0
```

`endpoint` 支持服务根地址、`/v1` 地址或完整的 Chat Completions 地址。云端服务通常需要 API Key；本地兼容服务可以留空。API Key 会以明文保存在配置文件中，请限制文件权限并避免提交到版本控制。

使用指定 profile 或让模型生成测试：

```bash
pada diagnose \
  --problem problem.md \
  --code main.rs \
  --profile local \
  --generate-tests
```

### 报告与会话

导出 Markdown 报告或会话记录：

```bash
pada diagnose --problem problem.md --code main.rs --report result.md
pada diagnose --problem problem.md --code main.rs --save session.json
```

查看、继续或回放自动保存的会话：

```bash
pada history
pada history 1 --full
pada resume 1
pada replay 1
```

`replay` 只展示保存的报告，不会重新编译、运行测试或调用模型。

### 执行安全、预算、超时与取消

可以限制当前会话或跨会话累计的模型 Token 用量：

```bash
pada diagnose --problem problem.md --code main.rs --budget 10000
pada diagnose --problem problem.md --code main.rs --period-budget 100000
```

`--compile-timeout` 设置每个 rustc/Cargo 子进程的超时秒数，默认 120 秒；`--run-timeout` 设置每个外部测试的超时秒数，默认 10 秒。

学生代码默认使用 `--sandbox auto` 执行。在 Linux/WSL2 且 bubblewrap 可用时，PADA 会隐藏本机用户主目录、将提交目录设为只读、使用临时 Cargo target、隔离网络和进程命名空间；系统不支持时会明确警告，并保留资源限制后继续。需要保证绝不降级时使用：

```bash
pada diagnose --problem problem.md --code main.rs --sandbox required
```

`--sandbox off` 会关闭文件系统与网络隔离，适合明确可信且依赖特殊构建环境的代码；超时、内存和输出限制仍然生效，学生程序也保留新增进程/线程额度。默认边界为：编译内存 2048 MiB、学生程序内存 256 MiB、学生程序最多新增 64 个任务、stdout/stderr 每个流最多保留 1024 KiB。可以分别通过 `--compile-memory-mib`、`--run-memory-mib`、`--process-limit` 和 `--max-output-kib` 调整。沙箱内不允许联网，使用第三方依赖前应由用户在可信环境预先获取依赖。

长任务运行时，在终端输入 `q`、`cancel` 或 `exit` 并回车即可请求取消。使用 `--step` 可以在编译、测试和生成报告前逐阶段确认。

### 数据目录

数据默认保存在 `~/.pada`，也可以通过全局参数 `--data-dir` 或环境变量 `PADA_HOME` 修改：

```bash
pada --data-dir ./pada-data diagnose --problem problem.md --code main.rs
PADA_HOME=./pada-data pada history
```

配置、报告、用量和会话记录均保存在该目录下。设置 `NO_COLOR=1` 可关闭终端颜色。

### CLI 帮助

完整参数和默认值以命令行帮助为准：

```bash
pada --help
pada diagnose --help
pada resume --help
pada history --help
```

## 开发

核心业务使用 Rust 实现。`src/main.rs` 只负责 CLI 入口和工作流编排，主要领域逻辑位于库模块：

```text
src/
├── agent/       # DiagnosticEngine、交互、模型任务、提示增强、导出与进度
├── analysis/    # rustc 解析、分类、知识点映射、轮次差异和基础提示
├── config/      # 模型 profile 与配置向导
├── history/     # 会话、轨迹和序列化
├── memory/      # 学习画像与反馈
├── telemetry/   # Token、成本与预算
├── tools/       # 编译、运行和测试生成
├── models.rs    # 核心领域类型
├── report.rs    # 终端与 Markdown 报告
├── storage.rs   # 数据目录与文件生命周期
└── main.rs      # CLI 入口
```

### 第三方库

| 库 | 用途 |
|---|---|
| `clap` | CLI 参数和子命令解析 |
| `serde`、`serde_json` | 配置、会话、模型响应和测试数据的序列化 |
| `toml` | 读取和写入模型配置 |
| `ureq` | 调用 OpenAI 兼容 HTTP 接口 |
| `thiserror` | 定义项目错误类型 |
| `indicatif` | 终端进度展示 |
| `tempfile` | 管理编译和运行产生的临时文件 |
| `unicode-width` | 计算终端文本显示宽度 |
| `libc` | Unix 平台的进程与终端控制 |

常用开发命令：

```bash
cargo test --all-targets
cargo fmt --check
cargo clippy --all-targets --all-features
```

测试使用的 Rust 样例位于 `tests/fixtures/rust/`。架构与实现约束参见 [DESIGN.md](DESIGN.md)，开发约定参见 [AGENTS.md](AGENTS.md)。
