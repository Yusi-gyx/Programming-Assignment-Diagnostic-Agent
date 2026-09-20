# PADA — 多语言编程作业诊断 Agent

PADA（Programming Assignment Diagnostic Agent）是一个面向编程学习的诊断 Agent，支持 **Rust、C、C++ 和 Python**，提供 CLI 和本地 Web 界面。它结合编译器/解释器错误、测试结果和可选的大模型分析，用分层提示帮助学习者理解代码为什么出错，以及需要补充哪些知识。

对 Rust，PADA 还内置本地官方知识库（The Rust Programming Language、Rust Reference、rustc Error Index），诊断时离线推荐与当前错误相关的官方资料。

PADA 默认引导用户自行修改代码；只有最高提示等级才提供参考方案。

> **平台兼容性：** 当前版本主要在 Linux/WSL2 环境中开发和验证，并非只能在 WSL2 中运行。macOS 和原生 Windows 尚未经过完整兼容性测试；部分终端取消和子进程管理行为可能存在差异。Windows 用户目前优先推荐使用 WSL2。

## 安装

安装前请准备稳定版 Rust 工具链，并确认 `cargo` 和 `rustc` 可用：

```bash
rustc --version
cargo --version
```

PADA 自身使用 Rust 构建；按需诊断的语言还需要对应工具链（都不安装也不影响 PADA 构建与其他语言的诊断）：

| 语言 | 需要 | 可配置 |
|---|---|---|
| Rust | `rustc` + `cargo` | — |
| C | `clang` 或 `gcc` | `--cc`、`--c-std` |
| C++ | `clang++` 或 `g++` | `--cxx`、`--cpp-std` |
| C / C++ 多文件项目 | `cmake` | — |
| Python | `python3` | `--python` |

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

直接运行 `pada` 会进入终端引导，依次选择题目文件和源码提交（单文件或项目目录）；这也是日常使用最短的入口：

```bash
pada
```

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
pada[1]> /next
pada[2]> /hint 3
pada[3]> /recheck
```

`diagnose` 提供更短的 `run` 别名。用于脚本或 CI 时使用 `exec`，它会在输出一次诊断后直接退出；也可以在 `diagnose`/`run` 后添加 `-p/--print`：

```bash
pada exec --problem problem.md --code student.rs
```

诊断其他语言的单文件时，语言按扩展名自动识别（`.rs`/`.c`/`.cc|.cpp|.cxx`/`.py`），也可以显式指定：

```bash
pada diagnose --problem problem.md --code main.c
pada diagnose --problem problem.md --code main.py --language python
```

诊断项目时，将 `--code` 换成项目目录：

```bash
# Cargo 项目
pada diagnose --problem problem.md --project ./student_project

# CMake 项目（C 与 C++ 需显式指定语言）
pada diagnose --problem problem.md --project ./student_project --language cpp

# Python 项目（需显式入口文件）
pada diagnose --problem problem.md --project ./student_project --entry main.py
```

CMake 项目包含多个可执行目标时，PADA 会列出候选并要求用 `--target` 显式选择，不会猜测。

如果只需要执行一次并退出：

```bash
pada diagnose \
  --problem examples/reading_group_problem.md \
  --code examples/reading_group_student.rs \
  --print
```

## 核心功能

- 诊断 Rust（单文件/Cargo）、C、C++（单文件/CMake）和 Python（单文件/项目入口）提交
- 解析 rustc/Cargo JSON、GCC/Clang 文本和 Python SyntaxError/IndentationError 的位置、错误码及帮助信息
- 对错误分类并映射到**带语言命名空间**的知识点（Rust 的 Ownership 不会出现在 C/C++/Python 诊断中）
- 运行原生测试（cargo test / ctest / pytest）和 stdin/stdout JSON 测试，四种语言共用超时、取消、输出限制和沙箱层
- 提供五级教学提示，支持修改后的多轮重新诊断
- `recheck` 展示已解决、新出现、仍存在的问题及测试状态变化
- Rust 官方知识库：本地、离线、可追溯，Level 3+ 提示附带真实官方资料推荐
- 可选接入 OpenAI Chat Completions 兼容模型，增强提示并生成边界测试
- 导出 Markdown 报告，保存、恢复和回放诊断会话
- 记录 Token 与成本，支持会话预算和跨会话预算
- 为长任务显示阶段进度，并支持协作式取消
- 隔离学生代码并限制内存、进程数、运行时间和输出大小
- 提供与 CLI 功能一致的本地 Web 界面

基础编译、测试、分类和提示不依赖模型；未配置模型、未同步知识库时仍可正常使用。

## Web 界面

启动本地 Web 服务：

```bash
pada web
```

然后访问 `http://127.0.0.1:7878`。Web 界面覆盖新诊断（含语言选择）、单文件/项目提交、导师会话、分层提示、自由追问、实时 `/` 命令候选、重新检查、测试、模型配置、历史、恢复、回放、导出、Token 用量、进度、取消和环境检查。右侧默认把诊断流渲染为错误卡片、阶段进度、状态消息、统计面板和 Markdown 代码块，也可以随时切换到“原始”视图查看完整 CLI 输出。标题栏的 `A− / px / A+` 控件可在 10–20 px 之间调整两种输出视图的字号，点击中间数值恢复默认值；偏好保存在浏览器本地。

诊断输出是流式显示的：会话运行期间，新输出以约 100 毫秒的粒度增量刷新，模型回复和工具进度会边生成边出现，而不是等待整段完成。页面右上角可以在浅色、深色和跟随系统三种主题之间切换；选择会保存在浏览器本地，下次打开时自动应用。

“模型配置”打开可视化 Profile 面板，可从 DeepSeek、Ollama 或自定义 OpenAI 兼容接口预设开始，直接新增、编辑、删除和一键启用配置，并调整上下文、Reasoning、价格及高级输出上限。读取配置时不会把已保存的 API Key 返回浏览器；Key 输入留空表示保留，只有勾选“清除已保存的 Key”才会删除。Profile 切换对新会话生效，已经运行的会话保持启动时的配置。

“高级 CLI 参数”入口接受除 `web`、`--data-dir` 和内部参数外的全部 PADA 参数，因此 CLI 新增能力不需要在 Web 端重新实现。浏览器中填写的路径是运行 PADA 服务的本机路径，不会上传文件。

Web 服务默认只监听回环地址且没有身份认证。如果确实需要从其他设备访问，必须显式指定地址并确认风险：

```bash
pada web --bind 0.0.0.0:7878 --allow-remote
```

远程模式会暴露本机诊断能力和会话内容，只应在受信任、已有网络隔离的环境中使用。

## 使用方法

### 提交与测试

`--problem` 接收 UTF-8 题目文本，通常为 Markdown。`--code` 与 `--project` 必须且只能提供一个：

```bash
# Rust 单文件
pada diagnose --problem problem.md --code student.rs

# Cargo 项目
pada diagnose --problem problem.md --project ./student_project
```

### 语言识别与工具链

`--language` 默认 `auto`，只做确定性识别：单文件按扩展名，项目按清单文件（`Cargo.toml` → Rust、`CMakeLists.txt` → C/C++）。无法唯一判断时（CMake 的 C/C++ 之别、未知扩展名、Python 项目入口）PADA 拒绝猜测并要求显式指定：

```bash
pada diagnose --problem problem.md --code mystery_file --language c
pada diagnose --problem problem.md --project ./cmake_proj --language cpp --target app
pada diagnose --problem problem.md --project ./py_proj --language python --entry main.py
```

工具链探测：C 依次探测 `clang`、`gcc`；C++ 依次探测 `clang++`、`g++`；Python 探测 `python3`。可用 `--cc`、`--cxx`、`--python` 指定路径，`--c-std`、`--cpp-std` 指定语言标准。工具不存在时诊断返回明确的环境错误（`pada doctor` 可按语言检查）。pytest 在项目声明测试（`pytest.ini`、`pyproject.toml [tool.pytest]` 或 `tests/` 目录）或用户通过 `--native-tests` 要求时运行；不可用时给出可操作的安装提示。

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

常用交互命令如下。在交互终端输入 `/` 后，不需要按回车，输入框下方会立即显示完整命令列表；继续输入字母会实时过滤候选项，唯一匹配时可按 `Tab` 补全。为兼容旧版本，这些命令也可以省略 `/`。单独输入 `/ask` 只进入对话模式并等待 `pada[对话]>` 后的新问题；普通文本则会直接作为围绕当前诊断的追问，仍受提示等级和模型配置约束。

| 命令 | 作用 |
|---|---|
| `/next` / `/hint [1-5]` | 升级提示或切换提示等级 |
| `/ask [问题]` | 在 hint 3/4/5 后围绕当前错误追问；模型只解释和引导，不提供直接修改方法 |
| `/recheck` | 重新读取修改后的代码，诊断并展示与上一轮的差异 |
| `/show` | 再次显示当前报告 |
| `/test <文件.json>` | 更换外部测试并重新诊断 |
| `/case` | 使用模型生成边界测试 |
| `/effort [模式]` | 查看或切换诊断深度 |
| `/status` / `/usage` | 查看会话状态或本次会话的 Token 与成本 |
| `/config` / `/model` | 配置或切换模型 profile |
| `/understood` / `/notyet` | 记录当前知识点是否已掌握 |
| `/save <文件名>` | 导出当前会话 |
| `/help` / `?` | 查看完整命令帮助 |
| `/exit` / `/quit` | 保存状态并退出 |

### 诊断深度

`--effort` 支持 `auto`、`low`、`medium`、`high`、`xhigh` 和 `max`，默认使用 `medium`。等级越高，模型可获得的相关源码越多，并可能增加验证次数；`low` 会跳过测试。

```bash
pada diagnose \
  --problem problem.md \
  --code main.rs \
  --effort high
```

### 模型配置

模型仅用于语义增强和测试生成。可以运行 `pada config`，或在导师模式输入 `/model` 完成配置；也可以编辑数据目录中的 `config.toml`：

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

### Rust 官方知识库

知识库是本地、离线、可版本化的官方资料层，收录三个来源（均为 MIT OR Apache-2.0 许可）：The Rust Programming Language、Rust Reference 和 rustc Error Index：

```bash
# 查看状态（未同步时给出初始化指引）
pada kb status

# 显式同步（普通诊断绝不静默联网；支持进度显示和协作式取消）
pada kb sync rust-official

# 本地检索（错误码或关键词）
pada kb search E0382
pada kb search ownership
```

同步过程记录来源、官方 URL、版本（Last-Modified/ETag）、许可、同步时间和内容 SHA-256；下载与索引先写入临时目录，全部成功后原子替换，失败不会破坏已有索引。检索是确定性三级流水：rustc 错误码精确映射 → Rust 知识点策划映射 → 本地全文检索，结果去重并限制数量。诊断时，Level 3 及以上提示、CLI 报告、Web 卡片、Markdown 导出和会话历史都会附带真实可追溯的官方资料推荐；C/C++/Python 诊断不会收到 Rust 资料。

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
pada resume --last
pada replay 1
```

`replay` 只展示保存的报告，不会重新编译、运行测试或调用模型。

### 执行安全、预算、超时与取消

可以限制当前会话或跨会话累计的模型 Token 用量：

```bash
pada diagnose --problem problem.md --code main.rs --budget 10000
pada diagnose --problem problem.md --code main.rs --period-budget 100000
```

`--compile-timeout` 设置每个编译器/解释器子进程的超时秒数，默认 120 秒；`--run-timeout` 设置每个外部测试的超时秒数，默认 10 秒。

学生代码默认使用 `--sandbox auto` 执行。在 Linux/WSL2 且 bubblewrap 可用时，PADA 会隐藏本机用户主目录、将提交目录设为只读、使用临时 Cargo target、隔离网络和进程命名空间；系统不支持时会明确警告，并保留资源限制后继续。需要保证绝不降级时使用：

```bash
pada diagnose --problem problem.md --code main.rs --sandbox required
```

`--sandbox off` 会关闭文件系统与网络隔离，适合明确可信且依赖特殊构建环境的代码；超时、内存和输出限制仍然生效，学生程序也保留新增进程/线程额度。默认边界为：编译内存 4096 MiB、学生程序内存 256 MiB、学生程序最多新增 64 个任务、stdout/stderr 每个流最多保留 1024 KiB。可以分别通过 `--compile-memory-mib`、`--run-memory-mib`、`--process-limit` 和 `--max-output-kib` 调整。沙箱内不允许联网，使用第三方依赖前应由用户在可信环境预先获取依赖。

长任务运行时，在终端输入 `q`、`cancel` 或 `exit` 并回车即可请求取消。使用 `--step` 可以在编译、测试和生成报告前逐阶段确认。

### 数据目录

数据默认保存在 `~/.pada`，也可以通过全局参数 `--data-dir` 或环境变量 `PADA_HOME` 修改：

```bash
pada --data-dir ./pada-data diagnose --problem problem.md --code main.rs
PADA_HOME=./pada-data pada history
```

配置、报告、用量、知识库（`kb/rust-official/`）和会话记录均保存在该目录下。设置 `NO_COLOR=1` 可关闭终端颜色。

可以用 `-C/--cd` 在启动前切换工作目录。`pada config` 可在诊断前管理模型 profile，`pada doctor` 会按语言检查工具链（rustc/cargo、clang/gcc、clang++/g++、cmake、python3）、bubblewrap 和本地配置——只有所有语言的工具链都不可用时才报错：

```bash
pada -C ./assignment
pada config
pada doctor
pada kb status
pada web --help
```

### CLI 帮助

完整参数和默认值以命令行帮助为准：

```bash
pada --help
pada diagnose --help
pada resume --help
pada history --help
pada web --help
pada kb --help
pada doctor
```

## 开发

`src/main.rs` 只负责 CLI/Web 启动和工作流编排，`src/web.rs` 负责本地界面适配，主要领域逻辑位于其他库模块：

```text
src/
├── agent/       # DiagnosticEngine、交互、模型任务、提示增强、导出与进度
├── analysis/    # rustc/GCC/Clang/Python 解析、分类、知识点映射、轮次差异和基础提示
├── config/      # 模型 profile 与配置向导
├── history/     # 会话、轨迹和序列化
├── kb/          # Rust 官方知识库（同步、索引、确定性检索）
├── language.rs  # Language 枚举与确定性语言识别
├── languages/   # 语言后端（rust / c / cpp / python）
├── memory/      # 学习画像与反馈
├── telemetry/   # Token、成本与预算
├── tools/       # rustc/cargo、clang/gcc/cmake、python、运行器和测试生成
├── models.rs    # 核心领域类型（含带语言命名空间的知识点）
├── report.rs    # 终端与 Markdown 报告
├── storage.rs   # 数据目录与文件生命周期
├── web.rs       # 本地 Web 服务、页面与会话适配
└── main.rs      # CLI / Web 启动入口
```

### 第三方库

| 库 | 用途 |
|---|---|
| `clap` | CLI 参数和子命令解析 |
| `serde`、`serde_json` | 配置、会话、模型响应和测试数据的序列化 |
| `toml` | 读取和写入模型配置 |
| `ureq` | 调用 OpenAI 兼容 HTTP 接口与知识库同步下载 |
| `sha2` | 知识库来源内容哈希 |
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

测试样例按语言放在 `tests/fixtures/{rust,c,cpp,python}/`，知识库测试使用 `tests/fixtures/kb/` 中的固定小型 fixture，不依赖公网。真实工具链的集成测试先检测环境，不可用时显式跳过。架构与实现约束参见 [DESIGN.md](DESIGN.md)，开发约定参见 [AGENTS.md](AGENTS.md)。
