# PADA — 多语言编程学习诊断与伴学 Agent

PADA（Programming Assignment Diagnostic Agent）是一个面向编程新手的多语言诊断与学习伴侣，支持 **Rust、C、C++ 和 Python**，提供 **CLI、本地 Web 与 Tauri 2 跨平台桌面应用（Windows / Linux / macOS）**三种形态。它把作业诊断、**默认严格逐级隐藏的五级提示**、离线概念微课与预测实验（`learn`）、自动错题本（`notebook`）和间隔复习微练习（`practice`）连成完整学习闭环。

对 Rust、C、C++ 和 Python，PADA 均内置严格按语言隔离的本地官方知识库（Rust Book/Reference/Error Index、GNU C Manual、ISO C++ Core Guidelines、Python 3 Built-in Exceptions & Tutorial），诊断与概念学习时离线推荐对应语言的官方权威资料。

PADA 默认引导用户自行修改代码；只有最高提示等级才提供参考方案，且绝不自动改写学生作业源码。

> **平台兼容性：** CLI、本地 Web 与 Tauri 2 桌面应用均已适配 **Linux / macOS / Windows**（Linux 支持 `bubblewrap` + `setrlimit` 沙箱，macOS 支持进程组回收 + 超时与输出限制，Windows 支持 Win32 Job Object 进程树回收、`CREATE_NO_WINDOW` 无黑框执行与 `.exe` 产物处理）。Windows 下诊断 C/C++ 推荐使用 LLVM Clang 或 MSYS2 MinGW-w64 GCC + CMake；可通过 [.github/workflows/desktop-release.yml](.github/workflows/desktop-release.yml) 在三端自动测试并打包安装包。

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
| C | `clang` 或 `gcc` | `--cc`、`--c-std`、`--sanitize` |
| C++ | `clang++` 或 `g++` | `--cxx`、`--cpp-std`、`--sanitize` |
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
- 解析 rustc/Cargo JSON、GCC/Clang 文本（含 `note:` 次要 span 与自动源码行补全）和 Python SyntaxError/IndentationError/Traceback，以及 C/C++ 默认轻量 UBSan（`--sanitize auto`）与可选 ASan 运行期诊断
- 对错误分类并映射到**带语言命名空间**的知识点（四语言严格隔离，Rust 的 Ownership 不会出现在 C/C++/Python 诊断中）
- 运行原生测试（cargo test / ctest / pytest）和 stdin/stdout JSON 测试，四种语言共用超时、取消、输出限制和沙箱层
- 提供**默认严格逐级隐藏**的五级教学提示（Level 1–3 按等级渐进披露位置、源码行、异常/错误码与知识点，可随时通过 `--show-evidence` / `/evidence` 切换查看完整底层证据），支持修改后的多轮重新诊断
- `recheck` 展示已解决、新出现、仍存在的问题及测试状态变化，并在问题修复时自动为错题本记录前后源码 diff
- **概念学习与沙箱实验（`pada learn` / `pada path`）**：内置 40 篇 Rust/C/C++/Python 离线概念课（每语言各 10 篇），支持错误码/关键词检索、DAG 阶段学习路径、对应语言官方资料融合与真实工具链 Predict-the-Output 实验
- **自动错题本（`pada notebook`）**：自动采集并去重作业错误，修复后生成前后行级 diff，支持个人笔记、历史回填与 Markdown 导出
- **间隔复习与微练习（`pada practice`）**：结合遗忘衰减曲线生成到期复习队列，内置 40 道通过真实双验证的离线微练习（每语言各 10 题），在隔离工作区判题并更新掌握度，可选生成双验证 LLM 变式题
- 四语言官方知识库：本地、离线、可追溯（错误码/异常精确映射 + 同语言策划映射 + BM25 同义词），严格按语言隔离，Level 3+ 提示与概念课附带真实官方文档推荐
- 可选接入 OpenAI Chat Completions 兼容模型，增强提示并生成边界测试
- 导出 Markdown 报告，保存、恢复和回放诊断会话
- 记录 Token 与成本，支持会话预算、历史周期预算以及 `[budget]` 按日/按周预算限制
- 为长任务显示阶段进度，并支持协作式取消（CLI 非阻塞监听 + Web 带外 `/cancel`）
- 隔离学生代码并限制内存、进程数、运行时间和输出大小
- 提供由进程内 SSE 事件流驱动、带 CSRF 防护的模块化本地 Web 工作台

基础编译、测试、分类和提示不依赖模型；未配置模型、未同步知识库时仍可正常使用。

## 桌面应用（Tauri 2：Windows / Linux / macOS）

除终端 CLI 与浏览器 `pada web` 外，仓库在 [desktop/](desktop/README.md) 提供了独立的 **Tauri 2** 原生桌面端工程：

- 直接在进程内以随机空闲端口 `127.0.0.1:0` 启动 `pada::web::start_embedded_server`，与 CLI/Web 共享同一份诊断核心、前端界面与 `~/.pada`（Windows 为 `%USERPROFILE%\.pada`）用户数据目录；
- 原生系统文件/文件夹选择框、拖放题目与代码文件直接填路径、外部编辑器保存源码后自动提示“检测到代码已保存修改 · 重新诊断”、原生 Markdown 保存框、官方文档外链系统浏览器打开与关闭窗口自动清理全部子进程；
- 与根 `Cargo.toml` 依赖严格隔离，只使用 CLI 时无需安装 GTK/WebKit2GTK。详细打包指引见 [desktop/README.md](desktop/README.md)。

## Web 界面

启动本地 Web 服务：

```bash
pada web
```

然后访问 `http://127.0.0.1:7878`。Web 服务与 CLI 共享同一进程内 `TutorSession` 引擎，通过 **HTTP SSE（`GET /api/sessions/{id}/events`，支持 `Last-Event-ID` 断线续传和心跳保活）** 实时推送结构化诊断卡片、阶段进度、模型流式输出和用量统计，并提供独立的 **带外 `POST /api/sessions/{id}/cancel`**，可随时打断卡住的编译或模型调用。

工作台包含六个主要视图：

1. **作业诊断**：支持语言选择、单文件/项目提交、严格逐级隐藏 / 完整证据切换、实时 `/` 命令候选、自由追问、`/recheck` 差异与实时流式卡片；
2. **概念学习（Learn）**：浏览 40 篇离线多语言概念课（每语言 10 篇）、查看分语言学习路径、按错误码检索，并在真实工具链沙箱中运行 Predict-the-Output 与自由实验；
3. **错题本（Notebook）**：按语言/状态筛选自动收集的错题、查看修复前后 diff、保存个人笔记、从历史会话回填或导出 Markdown；
4. **间隔练习（Practice）**：查看遗忘曲线推荐队列、直接挑选或开始 40 道双验证微练习，在浏览器内编辑并在真实沙箱判题；
5. **官方知识库（KB）**：按 Rust / C / C++ / Python 分语言查看同步状态、按需手动同步与离线检索；
6. **历史与环境 / 学习画像 / 设置**：查看执行轨迹与工具链体检、按语言查看掌握度进度条，管理模型与工具链配置。

“模型配置”面板支持 DeepSeek、Ollama 及自定义 OpenAI 兼容预设的新增、编辑、删除与启用，并可同时配置 `[toolchain]` 默认编译器与 `[budget]` 预算上限。安全边界：页面无内联脚本（严格 CSP），所有写接口强制校验随机生成的 `X-PADA-Token`（CSRF）与同源请求头；读取配置绝不返回明文 API Key，变更 Endpoint 主机时拒绝静默沿用旧 Key。

Web 服务默认只监听回环地址。如果确实需要从其他设备访问，必须显式指定地址并确认风险：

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

工具链探测：C 依次探测 `clang`、`gcc`；C++ 依次探测 `clang++`、`g++`；Python 探测 `python3`。可用 `--cc`、`--cxx`、`--python` 指定路径，`--c-std`、`--cpp-std` 指定语言标准，`--sanitize auto|ubsan|address|off` 控制 C/C++ 单文件运行期 Sanitizer（默认 `auto` 启用轻量 UBSan `-fsanitize=undefined -fno-sanitize-recover=all` 以捕获数组越界/空指针/有符号溢出，工具链不支持时自动回退 `-g`；显式 `--sanitize address` 启用 ASan+UBSan 并为该次测试放宽虚拟内存上限 `RLIMIT_AS`）。工具不存在时诊断返回明确的环境错误（`pada doctor` 可按语言检查）。pytest 在项目声明测试（`pytest.ini`、`pyproject.toml [tool.pytest]` 或 `tests/` 目录）或用户通过 `--native-tests` 要求时运行；不可用时给出可操作的安装提示。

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

### 五级提示与默认严格逐级隐藏

PADA 默认采用**严格逐级隐藏模式（`Progressive`）**，防止在低提示等级下泄露高层诊断细节：

| 等级 | 默认可见内容 | 默认隐藏内容 |
|---|---|---|
| 1 | 错误类别与失败用例数 | 文件/行号、错误码、失败用例名、原始报错、期望/实际输出 |
| 2 | 文件位置、主位置源码行（含 Python Traceback 与 C/C++ Sanitizer 触发行）或失败用例名 | 错误码、异常类型、知识点、官方资料、原始报错、期望/实际输出 |
| 3 | 错误码/运行期异常类型、带语言归属的知识点、同语言官方知识库推荐 | 原始完整编译报错、期望/实际输出、完整运行时错误堆栈 |
| 4 | 完整底层证据 + 修改方向 | 完整修正代码 |
| 5 | 完整底层证据 + 最小参考方案 | 不直接修改学生源码 |

使用 `--hint <1-5>` 指定初始等级，需要一次性展示完整底层证据时附加 `--show-evidence`（或在导师模式输入 `/evidence` 切换）：

```bash
pada diagnose --problem problem.md --code main.rs --hint 3
pada diagnose --problem problem.md --code main.rs --hint 1 --show-evidence
```

### 导师模式

常用交互命令如下。在交互终端输入 `/` 后，不需要按回车，输入框下方会立即显示完整命令列表；继续输入字母会实时过滤候选项，唯一匹配时可按 `Tab` 补全。为兼容旧版本，这些命令也可以省略 `/`。单独输入 `/ask` 只进入对话模式并等待 `pada[对话]>` 后的新问题；普通文本则会直接作为围绕当前诊断的追问，仍受提示等级和模型配置约束。

| 命令 | 作用 |
|---|---|
| `/next` / `/hint [1-5]` | 升级提示或切换提示等级 |
| `/evidence` | 在严格逐级隐藏与完整底层证据模式间切换 |
| `/ask [问题]` | 在 hint 3/4/5 后围绕当前错误追问；模型只解释和引导，不提供直接修改方法 |
| `/recheck` | 重新读取修改后的代码，诊断并展示与上一轮的差异，同时更新错题本与掌握度 |
| `/notebook [笔记]` | 查看当前错题记录或为最近错题添加个人笔记 |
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

[toolchain]
# 可选：持久化 C / C++ / Python 工具链、语言标准与 Sanitizer 默认值
# cc = "/usr/bin/clang"
# cxx = "/usr/bin/clang++"
# python = "/usr/bin/python3"
# c_std = "c11"
# cpp_std = "c++20"
# sanitize = "auto"   # auto | ubsan | address | off

[budget]
# 可选：持久化 Token 预算上限
# session_tokens = 20000
# daily_tokens = 100000
# weekly_tokens = 500000
```

`endpoint` 支持服务根地址、`/v1` 地址或完整的 Chat Completions 地址。云端服务通常需要 API Key；本地兼容服务可以留空。配置文件在 Unix 上以 `0600` 权限原子保存，仍应避免提交到版本控制。

使用指定 profile 或让模型生成测试：

```bash
pada diagnose \
  --problem problem.md \
  --code main.rs \
  --profile local \
  --generate-tests
```

### 概念学习、错题本与间隔复习微练习

除了作业诊断，PADA 提供面向编程新手的三项离线伴学命令：

```bash
# 1. 概念学习、分语言学习路径与真实沙箱预测实验（40 篇离线多语言课程，每语言各 10 篇）
pada path --language rust                # 查看基于前置依赖与掌握度的分阶段学习路径
pada learn --language rust               # 列出 Rust 概念课
pada learn E0382                         # 按错误码或知识点直接学习并融合官方资料
pada learn lab rust-ownership            # 进入 Predict-the-Output 沙箱实验

# 2. 自动错题本（诊断自动采集，/recheck 修复后记录前后 diff）
pada notebook list                       # 查看错题列表
pada notebook show <id>                  # 查看错题详情与前后源码 diff
pada notebook note <id> "遍历容器改用引用" # 添加个人总结笔记
pada notebook backfill                   # 从已有历史会话幂等回填错题
pada notebook export --out review.md     # 导出 Markdown 错题集

# 3. 间隔复习与隔离微练习（40 道双验证离线微练习，每语言各 10 题）
pada practice queue                      # 查看基于遗忘衰减的到期复习队列
pada practice list --language python     # 浏览各语言微练习
pada practice start                      # 在隔离工作区启动推荐微练习（不修改作业文件）
pada practice check <drill-id>           # 用真实工具链判题并更新掌握度
```

### 多语言官方知识库

知识库是本地、离线、可版本化、严格按语言隔离的官方资料层，支持四套来源：
- `rust-official`：The Rust Programming Language、Rust Reference、rustc Error Index（MIT OR Apache-2.0）
- `python-official`：Python 3 Built-in Exceptions 与 Official Tutorial（PSF-2.0 / 0BSD）
- `c-official`：The GNU C Reference Manual（GFDL-1.3-or-later）
- `cpp-official`：ISO C++ Core Guidelines（MIT）

```bash
# 查看四语言各自同步状态（未同步时给出初始化指引）
pada kb status

# 显式同步单语言或全部来源（普通诊断绝不静默联网；支持进度显示和协作式取消）
pada kb sync rust-official
pada kb sync python-official
pada kb sync c-official
pada kb sync cpp-official
pada kb sync all

# 本地离线检索（支持 --language 指定 rust/c/cpp/python）
pada kb search E0382
pada kb search --language python ZeroDivisionError
pada kb search --language c 指针
pada kb search --language cpp RAII
```

同步过程记录来源、官方 URL、版本（Last-Modified/ETag）、许可、同步时间和内容 SHA-256；下载与索引先写入临时目录，全部成功后原子替换，失败不会破坏已有索引。检索是确定性三级流水：错误码/Python 内置异常精确映射 → 同语言知识点策划映射 → 本地 BM25 全文检索（含中英文同义词），结果去重并限制数量。诊断时，Level 3 及以上提示、CLI 报告、Web 卡片、Markdown 导出和会话历史都会附带对应语言真实可追溯的官方文档推荐，绝不跨语言混入。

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

配置、报告、用量、知识库（`kb/{rust,python,c,cpp}-official/`）和会话记录均保存在该目录下。设置 `NO_COLOR=1` 可关闭终端颜色。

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

`src/main.rs` 仅作为极薄入口委派给 `src/cli/`，核心会话逻辑位于 `src/app/`（CLI 与 Web 共用），前端和离线课程内容分别放在 `web/` 和 `content/`：

```text
src/
├── app/         # 进程内 TutorSession、强类型 SessionEvent 与 doctor 检查
├── cli/         # CLI 参数解析、Raw TTY 补全、非阻塞取消和终端渲染
├── web/         # 本地 HTTP/SSE 事件流、CSRF 防护、REST API 与静态资源嵌入
├── learn/       # 离线多语言概念课目录、错误码/KB 融合与沙箱实验
├── notebook/    # 自动错题本、行级 diff、笔记、回填与 Markdown 导出
├── practice/    # 间隔复习调度、离线微练习、隔离工作区与双验证沙箱
├── agent/       # DiagnosticEngine、交互、模型任务、提示增强、导出与进度
├── analysis/    # rustc/GCC/Clang/Python 解析、分类、知识点映射、轮次差异和基础提示
├── config/      # 模型 profile、[toolchain]、[budget] 与配置向导
├── history/     # 会话、轨迹和序列化
├── kb/          # 四语言官方知识库（同步、索引、BM25 确定性检索、严格语言隔离）
├── language.rs  # Language 枚举与确定性语言识别
├── languages/   # 语言后端（rust / c / cpp / python）
├── memory/      # 遗忘衰减学习画像与间隔复习调度
├── telemetry/   # Token、成本与会话/日/周/周期预算
├── tools/       # rustc/cargo、clang/gcc/cmake、python、运行器和测试生成
├── models.rs    # 核心领域类型（含带语言命名空间的知识点）
├── report.rs    # 严格逐级隐藏终端与 Markdown 报告
├── storage.rs   # 数据目录与原子持久化
└── main.rs      # 极薄入口
web/             # 模块化 ES2022 Web UI（HTML/CSS/JS、桌面桥接 desktop.js）与 node --test 单测
desktop/         # 独立 Tauri 2 跨平台桌面端工程（Windows / Linux / macOS）与多平台图标
content/         # 离线结构化课程（lessons/*.json）与微练习（drills/*.json）
scripts/         # validate_content.py 等静态内容校验脚本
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

常用开发与验证命令：

```bash
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-targets --no-fail-fast
node --test web/tests/*.test.mjs
python3 scripts/validate_content.py
```

测试样例按语言放在 `tests/fixtures/{rust,c,cpp,python}/`，知识库测试使用 `tests/fixtures/kb/` 中的固定小型 fixture，不依赖公网；自动化回归评测集分为 Rust 40 例（`evals/dataset/` + `tests/eval_regression_tests.rs`）与 C/C++/Python 24 例（`evals/multilang_dataset/` + `tests/multilang_eval_tests.rs`）。真实工具链的集成测试先检测环境，不可用时显式跳过。架构与实现约束参见 [DESIGN.md](DESIGN.md)，开发约定参见 [AGENTS.md](AGENTS.md)。
