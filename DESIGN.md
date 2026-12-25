# PADA 设计文档

PADA（Programming Assignment Diagnostic Agent）是一个面向 Rust、C、C++、Python 编程学习的诊断与伴学 Agent，提供 CLI、本地 Web 与 Tauri 2 跨平台桌面应用（Windows / Linux / macOS）三种界面。它的目标不是尽快替学习者改好代码，而是把题目、编译器/解释器诊断、测试结果、离线概念课、错题本、间隔复习微练习和可选的模型分析组织成一条可复查的教学闭环，帮助学习者回答两个问题：

> 代码为什么错？我还没有掌握什么知识？

对 Rust、C、C++ 和 Python，PADA 均维护本地、离线、可追溯且严格按语言隔离的官方知识库（Rust Book/Reference/Error Index、GNU C Manual、ISO C++ Core Guidelines、Python 3 Built-in Exceptions & Tutorial），把真实诊断和概念课程与对应语言官方章节确定性关联起来。

---

## 1. 痛点分析

### 1.1 真正的痛点不是“有错误”，而是证据与知识之间有断层

Rust 已经拥有高质量编译器，测试框架也能准确报告成功或失败。对有经验的开发者，这些信息通常足够；对学习者，困难却发生在工具输出之后：他可能看到了错误码、文件位置和失败用例，但不知道哪个现象是根因、它对应什么语言规则，以及下一步应该验证什么。

编程作业诊断需要建立以下链路：

```text
题目约束 + 学生提交
        ↓
可复现证据（编译器 / 测试）
        ↓
错误类别与 Rust 知识点
        ↓
符合当前学习阶段的修改方向
        ↓
学生自行修改并重新验证
```

链路中任一环缺失，反馈都容易退化成“看不懂的报错”或“可以复制但没有学会的答案”。

### 1.2 现有工具为什么解决不好

| 工具类型 | 擅长解决的问题 | 在编程学习场景中的缺口 |
|---|---|---|
| `rustc` / Cargo | 精确判断程序是否合法，给出错误码、span、note 和 help | 面向语言规则而非课程进度；同一条诊断可能同时出现根因、受影响位置和修复建议，初学者难以确定阅读顺序 |
| `cargo test` / OJ | 可靠执行用例并判断通过或失败 | 通常只说明哪个用例失败、期望与实际结果是什么，不解释失败对应的算法边界或 Rust 知识点 |
| IDE 诊断与 Quick Fix | 就地展示错误、执行局部机械修改 | 关注当前文件和当前错误；不了解题目约束，也不会控制提示深度。自动 `clone`、改类型等操作可能消除报错，却掩盖应学习的所有权或建模问题 |
| 搜索引擎与错误码文档 | 提供完整的通用知识 | 内容与当前提交脱节；学习者仍需自己判断哪一段解释适用于当前代码，以及编译错误修复后是否满足题目 |
| 通用代码 Agent | 理解自然语言、解释代码、生成修复 | 默认目标通常是完成任务，容易直接给出整段正确代码；如果没有实际调用本地编译器和测试，还可能虚构位置、误判工具链行为或把猜测当成事实 |

这些工具本身并不差，它们只是分别优化了“语言实现”“自动化验证”“编辑效率”或“任务完成”，没有共同优化“让学习者在适量提示下完成推理”。

### 1.3 具体例子

#### 例 1：知道是 E0382，不等于理解了所有权

```rust
fn main() {
    let names = vec!["Ada", "Linus"];
    for name in names {
        println!("{name}");
    }
    println!("{}", names.len());
}
```

`rustc` 会准确指出 `names` 在循环中被移动、随后又被借用。初学者仍可能不理解：`for name in names` 隐式调用了按值的 `IntoIterator`，为什么改成遍历 `&names` 能保留容器，以及什么时候 `clone` 才合理。IDE 若直接应用一个能通过编译的修改，只解决了“红线”，没有建立“所有权转移—借用—后续使用”的知识联系。

PADA 需要先保留 E0382、主次 span 和编译器附注，再把它确定性映射到 `Ownership`，随后按提示级别逐步展示位置、概念和修改方向。

#### 例 2：测试失败只说明结果错，不说明边界错在哪里

```rust
fn count_positive(values: &[i32]) -> usize {
    values.iter().filter(|value| **value >= 0).count()
}
```

普通正数用例会通过；含 `0` 的边界用例可能暴露题目把“正数”定义为严格大于零，而实现使用了 `>= 0`。测试框架能给出输入、期望值和实际值，却不能仅凭退出码证明问题属于比较边界、题意理解还是测试数据错误。

PADA 先把失败记录为确定的 `TestResult`，顶层分类保持为 `LogicError`；只有需要语义判断时，才把题目、受限源码上下文和失败证据交给模型映射到 `AlgorithmLogic` 等受限知识点。模型的判断不能覆盖实际测试结果。

#### 例 3：一次性给完整答案会破坏学习过程

学生遇到可变借用冲突时，通用 Agent 往往直接返回一份可以编译的重写版本。作业虽然“完成”了，但学生没有经历定位冲突借用、判断引用存活范围、选择缩短作用域或调整数据流的过程，下次遇到 E0499/E0502 仍然无法独立解决。

PADA 将信息拆为五级：错误类别、错误位置、相关知识点、修改方向、参考方案。完整度更高的参考方案只在 Level 5 提供，而且只展示与错误有关的最小片段，不默认重写整个提交。

#### 例 4：修改后缺少连续反馈，学习者无法判断自己是否真的进步

学生可能修复 E0308，却新引入 E0382；也可能只是移动了代码行，使同一个错误的位置变化。若每轮反馈都是一段独立聊天文本，用户很难知道哪些问题已解决、仍存在或新出现。

PADA 的 `recheck` 使用不依赖行列号的编译问题指纹，并比较前后测试状态，显式生成“已解决 / 仍存在 / 新出现 / 测试转为通过 / 测试退化”的差异报告。

### 1.4 痛点带来的产品要求

因此，本项目的核心约束是：

1. 编译和测试事实必须来自真实工具执行，不能由模型推测。
2. 能由 Rust 稳定计算的解析、分类、状态和预算逻辑，不交给模型决定。
3. 默认逐级提示，不自动修改学生源文件。
4. 模型是可选增强；未配置模型、调用失败或预算耗尽时，基础诊断仍可工作。
5. 每轮诊断必须可追溯、可恢复，并能与下一轮确定性比较。
6. 学生代码是不可信输入，执行必须有超时、资源、输出和取消边界。

---

## 2. 场景定制方案

### 2.1 多语言共用的证据优先诊断管线

PADA 没有让模型“阅读代码后猜错误”，而是先运行所选语言的真实工具链：

- Rust 单文件通过 `rustc --error-format=json` 编译；Cargo 项目通过 `cargo check/build --message-format json` 检查并从 artifact 消息中定位可执行目标；Cargo 项目测试通过 `cargo test --no-fail-fast` 执行；
- C 单文件通过系统中的 Clang 或 GCC（优先 Clang）编译，默认在 `--sanitize auto` 下启用轻量 UBSan（`-g -fno-omit-frame-pointer -fsanitize=undefined -fno-sanitize-recover=all`，工具链不支持时透明回退 `-g`；可选 `--sanitize address` 启用 ASan+UBSan 并为学生进程放宽 `RLIMIT_AS`）；CMake 项目先 `cmake` 配置到临时构建目录再构建，可执行目标有歧义时要求显式 `--target`；
- C++ 使用独立模式（Clang++/G++），与 C 是不同的语言后端，共享 `note:` 次要 span 提取、源码行片段补全与 Sanitizer 运行期错误解析；
- Python 单文件通过真实解释器 `python3 -m py_compile` 做语法检查并补全源码行片段，外部用例通过受控子进程以解释器运行入口文件并由 `python_parser` 统一解析运行期 Traceback；检测到 pytest 且项目声明或用户要求时运行 `pytest`，pytest 不可用时给出可操作提示；
- 所有语言的外部作业用例都使用 stdin/stdout 契约逐项运行，共用超时、取消、输出限制和沙箱层。

`analysis::error_parser` 将 rustc/Cargo JSON 诊断解析为结构化的 `CompilerDiagnostic`，保留错误码、主位置、精确 span、源码高亮、note/help、建议替换及适用性，并附语言与工具名。解析器也保留文本诊断回退路径。GCC/Clang 文本诊断（`file:line:col: error: message` 与附加次要 `DiagnosticSpan` 的 `note:` 行）与 Python 的 `SyntaxError`/`IndentationError` 由各自解析器归一化为同一 `CompilerDiagnostic` 结构，并经 `hydrate_source_snippets` 补全主次 span 的真实源码行片段；运行期的 Python Traceback 与 C/C++ UBSan/ASan 报错则通过 `extract_runtime_evidence` 提取精确位置、源码行和异常/Sanitizer 类型，并在 CLI 与 Web SSE 中严格遵守 `DisclosureMode` 分级展示（L2 展示位置与源码行，L3 展示异常类型与知识点，L4+ 展示完整错误）。

随后，`analysis::classifier` 按语言使用静态规则完成错误码/消息到带语言归属的 `KnowledgePoint` 的映射。例如 Rust E0382 映射为 `Rust::Ownership`，E0499/E0502 映射为 `Rust::Borrowing`；C 的解引用/声明冲突映射到 `C::Pointers`，C++ 的模板错误映射到 `Cpp::Templates`，Python 的缩进错误映射到 `Python::Syntax`。未知错误允许保持“待分析”，而不是伪造高置信度标签。知识点枚举按语言拆分，Rust 的 Ownership/Borrowing 等概念不会出现在 C/C++/Python 诊断中，反向亦然。

证据优先级固定为：

```text
编译器 / 解释器结果 > 实际测试结果 > 内置映射 > LLM 语义判断
```

低优先级信息只能增强解释，不能改写高优先级事实。

### 2.2 五级提示控制与默认严格逐级隐藏（`DisclosureMode::Progressive`）

提示等级由 `HintLevel` 枚举表示，披露模式由 `DisclosureMode`（`Progressive` 默认 / `FullEvidence`）控制，两者均由 Rust 确定性执行，同时作用于 CLI 文本、Markdown 报告、SSE 推送事件和 Web 诊断卡片：

| 等级 | 严格逐级隐藏（默认 `Progressive`）下可见内容 | 默认隐藏内容 | 是否允许模型增强 |
|---|---|---|---|
| Level 1 `Category` | 错误类别与失败用例数（全部通过时展示通过用例名） | 文件位置、主行源码、错误码、失败用例名、原始编译器报错、期望/实际输出 | 否 |
| Level 2 `Location` | 文件与行列位置、主位置源码行（含 Python Traceback 与 C/C++ Sanitizer 触发行）或失败用例名 | 错误码、运行期异常类型、知识点、官方资料、原始编译器报错、期望/实际输出 | 否 |
| Level 3 `Concept` | 错误码/运行期异常类型、带语言归属的知识点、同语言官方知识库推荐、通用示例与自检问题 | 原始编译器完整消息、期望/实际输出、完整运行时错误堆栈 | 可选 |
| Level 4 `Direction` | 全部原始编译证据、失败输入/期望/实际/运行错误、针对性修改方向 | 完整修正版代码 | 可选 |
| Level 5 `Solution` | 全部证据 + 最小参考步骤与关键片段 | 不直接改写学生源文件 | 可选 |

用户可通过 `--show-evidence`、导师命令 `/evidence` 或 Web 证据开关显式切换为 `FullEvidence` 查看全部底层诊断证据。技术实现上，`analysis::hint` 总能生成确定性基础提示；`agent::solution::SolutionHintService` 只为 Level 3–5 做按需增强。Level 3 的提示词只允许讲通用概念和不同于本题的示例；Level 4 禁止输出完整修正版；Level 5 才允许给最小相关代码片段。

这套门控确保基础诊断为零模型调用，且在 Level 1–3 不会把高等级证据（如完整编译器错误、期望输出）提前泄露在报告或卡片中。

在查看 Level 3–5 提示后，学生还可以用 `ask [问题]` 进入围绕当前错误的多轮追问对话（`agent::dialogue`）。不携带问题的 `ask` 只切换模式，并等待 `pada[对话]>` 后的新输入，不会复用上一问。对话循环会区分自然语言问题与 Slash 命令：重复输入空的 `/ask` 只提示当前已在对话模式，其他 Slash 命令也不会被误发给模型，`/ask 问题` 则只提交命令后的问题正文。对话深度同样与当前提示等级挂钩：Level 3 只谈概念，Level 4 可谈修改方向，Level 5 可讨论参考方案思路。模型回复流式渲染：普通文本实时输出并按 Markdown 语义着色（标题、加粗、斜体、行内代码）；代码使用终端默认前景与背景，以适配用户的浅色、深色或自定义终端主题。模型输出受双重约束——系统提示词要求只解释和引导、不得给出直接修改方法，Rust 端再对每个代码段做确定性拦截：学生自定义标识符（含短变量名）重叠、与提交源码的代码行结构高度相似，或包含逐字复制的语句时，该代码段会被隐藏并替换为占位说明。无关的通用示例仍可展示；此规则是保守的代码泄露防线，不代替对非代码自然语言答案的模型约束。每次对话回复后都会输出该次模型调用的耗时、Token 与成本统计；对话的每一轮（用户输入、模型请求/响应、用量）都写入 `Session` 轨迹。模型生成期间只有取消命令立即生效，其他输入要求在下一次提示出现后重新提交，避免跨轮误复用。

对极短补丁，拦截器另以学生源码的局部语法作锚点：同一个绑定的初始化改写、对原有解引用/索引值直接追加 `clone()`、为缺失的 `Option` 匹配补上 `None` 分支。它们不降低全局相似度阈值；匹配到针对当前提交的代码时，围栏代码和短行内代码均在展示前隐藏。回归测试同时覆盖金标补丁和变量、场景不同的通用示例。

### 2.3 针对编译器位置的模型约束与结果校验

通用模型最容易出现的风险之一是“解释得像对的，但引用了不存在的位置”。PADA 在生成 Level 4 编译提示前，为 rustc 的主 span 和关联 span 分配 `P0`、`S0` 等证据 ID，并把精确行列、标签与高亮文本传入模型。模型必须返回带 `anchor` 和 `related_spans` 的 JSON：

```json
{
  "anchor": "P0",
  "related_spans": ["S0"],
  "content": "Markdown 提示"
}
```

Rust 端验证 ID 是否真实存在、主锚点是否正确、内容是否显式引用锚点。未知 ID、重复/缺失编号、空内容、非正常 `finish_reason` 或被长度上限截断的响应都不会进入诊断缓存和最终报告。

对于测试失败，模型只能从预定义 `KnowledgePoint` 枚举中选择最多三个标签；无法识别的标签被丢弃，越界用例编号不会改变其他用例的诊断。批量提示按原始测试编号重新排序和逐项校验，避免不同失败用例之间串线。

### 2.4 面向学习闭环的多轮状态与差异诊断

`DiagnosisSnapshot` 在每轮结束时提取两类稳定状态：

- 编译问题指纹：错误码 + 消息 + 文件，不把易变化的行列号作为身份；
- 测试状态：用例名到通过/失败的映射，且只在前后两轮都实际执行过测试时比较。

用户执行 `recheck` 后，`DiagnosisDiff` 生成已解决、新出现、仍存在、测试改善、测试退化和仍失败六类变化。新测试文件或恢复旧会话时提示等级回到 Level 1，避免沿用高等级提示而意外泄露答案。

每一步还会写入 `SessionStep`：用户输入、工具调用参数与输出、Agent 决策依据、模型请求/响应以及用量。`resume` 根据 `SessionContext` 重建诊断，`replay` 只读取保存的报告，不重新执行学生代码或调用模型。

### 2.5 为学生代码和长任务定制的跨平台执行边界

`tools::process` 是编译器、Cargo 和学生程序共用的受控子进程层：

- 墙钟超时，三端均支持进程树级回收：Unix（Linux / macOS）为子进程建立独立进程组（`setpgid`）并在取消或退出时 `SIGKILL` 整组；Windows 通过匿名 Win32 Job Object（`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`）确保取消或关闭窗口时回收全部孙进程，并统一设置 `CREATE_NO_WINDOW` 避免桌面 GUI 模式下弹出控制台黑框；
- stdout/stderr 并行排空且按字节截断，避免管道死锁和无限输出耗尽内存；
- Linux 上使用 `setrlimit` 限制地址空间、CPU、文件大小、文件描述符和学生程序可增加的任务数；`SandboxMode::Auto` 优先使用 bubblewrap 隐藏用户主目录、只读挂载提交、隔离网络及 PID/IPC/UTS；macOS / Windows 上自动回退原生进程组/Job Object + 超时 + 输出限制并在 `pada doctor` 中按平台给出准确状态；
- `SandboxMode::Required` 无法进入 bubblewrap 时拒绝运行，`Off` 则只关闭文件系统/网络隔离，不关闭超时和资源限制；
- 单文件产物与临时二进制统一拼接 `std::env::consts::EXE_SUFFIX`（Windows `.exe`）并放入 `TempDir`，避免污染学生目录并通过 RAII 自动清理。

### 2.6 键盘优先的 CLI 入口与会话控制

PADA 的命令行采用与现代编程 Agent 相近的三层入口，但所有交互仍围绕“诊断与教学”，不引入默认修改源码的行为：

1. `pada` 无参数启动终端引导，收集题目与提交路径后进入导师会话；非 TTY 环境无参数调用只输出帮助，不阻塞管道。
2. `pada diagnose`（别名 `run`）显式传入全部诊断参数并默认进入导师会话；`pada exec` 强制执行一次后退出，适合脚本与 CI。`diagnose`/`run` 也接受 `-p/--print`。
3. `pada resume [会话]` 进入历史选择器，`pada resume --last` 跳过选择器并恢复当前数据目录中最近的会话。

全局 `-C/--cd` 在解析相对路径和发现数据目录前切换工作目录。`config` 和 `doctor` 作为顶层命令提供诊断前配置与环境自检，避免用户必须先启动一次作业诊断才能管理模型。

导师会话使用 `/` 前缀命令，并在进入会话时展示提示等级、effort 和模型 profile。在 Unix TTY 中，输入层短暂进入 raw mode：首字符为 `/` 时立即在输入框下方展示命令目录，后续字符按前缀实时过滤，唯一候选可用 `Tab` 补全；提交、EOF 或异常退出时通过 RAII 恢复原终端属性。非 TTY 与非 Unix 环境退回稳定的逐行输入。`/next`、`/hint`、`/recheck` 等命令只驱动 Rust 中定义的状态转换；普通文本等价于 `/ask`，但仍经过 Level 3–5 门控、预算检查和代码泄露拦截。旧式无前缀命令继续兼容。当前选择可组合的行式界面而非全屏 TUI，以保留管道输出、屏幕阅读器支持和集成测试的稳定性。

### 2.7 进程内事件流驱动的本地 Web 界面与 Tauri 2 跨平台桌面端

Web 模式通过 `pada web` 启动，原生桌面端通过独立的 `desktop/src-tauri/`（Tauri 2）构建。核心会话编排下沉到 `app::TutorSession`，CLI（`src/cli/`）、本地 Web（`src/web/`）与桌面端共享同一进程内引擎和强类型 `SessionEvent` 事件协议：

- **进程内嵌入式服务（`src/web::start_embedded_server`）**：Tauri 2 桌面端直接链接 `pada` 库，在 `127.0.0.1:0` 随机回环端口启动进程内 HTTP/SSE 服务（无端口冲突），窗口关闭时调用 `EmbeddedServer::shutdown()` 取消所有活跃会话并回收全部子进程；
- **桌面原生桥接（`web/js/desktop.js`）**：浏览器下零依赖安全回退；在 Tauri 2 WebView 中自动启用系统原生文件/目录/保存对话框、窗口文件拖放归类、外链转交系统默认浏览器（Rust 侧 `on_navigation` 兜底拦截），并在活跃会话通过 `GET /api/sessions/{id}/file-mtime` 轻量检测外部编辑器保存变动并提示一键重新诊断（`/recheck`）；
- **HTTP SSE 实时事件流**：每个会话维护有界 `EventRingBuffer`（`Mutex + Condvar`）；浏览器/WebView 通过 `GET /api/sessions/{id}/events` 订阅，支持 `Last-Event-ID` 断线续传和 15 秒 `: heartbeat` 保活；会话状态、阶段进度、严格按 `DisclosureMode` 门控后的结构化诊断卡片、模型流式输出、用量统计和等待输入状态均通过事件驱动推送；
- **带外取消与会话回收**：`POST /api/sessions/{id}/cancel` 直接触发该会话的 `CancelToken`，无需排队等待输入提示即可立即打断卡住的编译、测试或模型调用；后台 reaper 线程按 TTL 自动回收空闲已结束会话；
- **模块化前端资产（`web/`）**：浏览器与桌面端共用 `web/index.html`、`web/styles.css` 与 `web/js/{app,desktop,icons,sse,render,diagnose,config,kb,learn,notebook,practice,history,progress}.js`（原生 ES2022 模块，经 `include_str!` 嵌入二进制），全站零内联脚本与零内联 `style="..."` 属性（普通 `pada web` 维持 `connect-src 'self'`，桌面嵌入模式仅额外放行 Tauri 2 IPC 协议 `ipc:` / `http://ipc.localhost` / `https://ipc.localhost`），并由 `node --test web/tests/*.test.mjs` 提供前端单测覆盖。页面采用左侧 216 px 导航栏（6 项主视图：作业诊断、概念学习、错题本、针对练习、官方知识库、历史与环境；底部 2 项独立页：学习画像、设置），作业诊断同页切换「新建诊断」与「五步进度条 + 65/35 读懂提示」双版面，错题本采用 Master-Detail 并列复盘视图，并支持跟随系统/浅色/深色主题、10–20 px 代码字号与窄屏响应式适配。

Web 与桌面安全边界如下：

- 默认只监听回环地址（Web `127.0.0.1:7878`、桌面 `127.0.0.1:0`）；非回环监听必须显式使用 `--allow-remote` 并提示风险；
- **CSRF 与跨站防护（`src/web/security.rs`）**：每次启动通过 `getrandom` 调用操作系统 CSPRNG 生成 128-bit 随机令牌注入首页 `<meta name="pada-csrf">`，所有写接口（`POST`/`PUT`/`DELETE`）严格校验 `X-PADA-Token`、`Host`、`Origin`/`Sec-Fetch-Site` 及 `Content-Type: application/json`，不通过一律返回 `403`；
- **API Key 防外泄保护**：配置读取接口只返回 `has_api_key`；编辑 Profile 时若变更了 Endpoint 主机/端口，服务端拒绝静默沿用旧 API Key，必须显式重填或清空；`config.toml` 在 Unix 上以 `0600` 权限原子落盘；
- 浏览器中的文件路径指向服务端本机，`/api/fs/list` 仅只读浏览目录（Windows 自动清理 `\\?\` 逐字前缀），桌面端优先走系统原生文件对话框，不上传文件；学生代码仍经过原有 sandbox、资源、超时和输出限制。

进度按“读取输入—编译—分析/测试—验证—报告/模型”等具体阶段通过 `SessionEvent::Progress` 与 `indicatif` 展示。模型调用运行在工作线程中，由 `CancelToken` 统一传递取消信号给子进程与 SSE 流解析器；CLI 的 `kb sync` 与长任务采用 `libc::poll` 非阻塞取消监听，取消或完成后立即释放终端控制权。

### 2.8 语言后端、确定性语言识别与工具链/周期预算配置

多语言支持遵循“语言无关核心 + 语言后端”的架构：

- `Language` 是强类型枚举（`Rust`、`C`、`Cpp`、`Python`），是所有公共结构（提交目标、诊断、知识点、报告、历史、学习画像、课程、错题、微练习、LLM 上下文）的组成部分；
- `SubmissionTarget` 覆盖四种单文件与三类项目（Cargo、CMake、Python 项目），C 与 C++ 共用 CMake 结构但语言归属不同；
- 每种语言一个后端，覆盖：目标识别、工具链探测、语法/编译检查、构建、可执行目标发现、原生测试、诊断解析、知识点映射和源码上下文收集；
- 诊断工作流、五级提示、差异诊断、报告、历史、预算和模型约束对所有语言共用。

语言识别是确定性的：单文件按扩展名识别（`.rs`/`.c`/`.cc|.cpp|.cxx|.C`/`.py`）；项目按清单文件识别（`Cargo.toml` → Rust）。CMake 项目无法从清单唯一判断 C 或 C++，Python 项目无法唯一判断入口文件时，PADA 拒绝猜测，要求用户通过 `--language`、`--entry` 或 `--target` 显式指定。`--language auto` 是唯一默认值，且只执行上述确定性规则。

工具链探测同样确定：C 依次探测 `clang`、`gcc`；C++ 依次探测 `clang++`、`g++`；Python 探测 `python3`（均可在 `config.toml` 的 `[toolchain]` 节中持久化默认值，含 `sanitize = "auto|ubsan|address|off"`，并用 CLI `--cc`/`--cxx`/`--python`/`--c-std`/`--cpp-std`/`--sanitize` 覆盖）。工具不存在时返回明确的环境诊断，不 panic、不下载。

预算配置支持 `[budget]` 节（`session_tokens`、`period_tokens`、`daily_tokens`、`weekly_tokens`），`telemetry::UsageTracker` 按 UTC 日期维护每日用量（`daily_tokens`），所有写盘通过只读重读-合并-原子替换防止并发覆盖，并在每次模型调用前阻断超额请求。

读取旧会话与旧报告时，缺失的语言字段按 serde 默认回退为 Rust；重新保存时写入显式语言。

### 2.9 四语言本地官方知识库

知识库是本地、可版本化、可追溯、诊断时离线可用且严格按语言隔离的资料层，覆盖全部四种支持语言：

| 语言 / 来源 ID | 收录来源 | 官方地址 | 许可 |
|---|---|---|---|
| Rust (`rust-official`) | The Rust Programming Language、Rust Reference、rustc Error Index | `doc.rust-lang.org/stable/{book,reference}/print.html`、`error_codes/E####.html` | MIT OR Apache-2.0 |
| Python (`python-official`) | Python 3 Built-in Exceptions + Official Tutorial（6 篇核心章节） | `docs.python.org/3/library/exceptions.html`、`tutorial/*.html` | PSF-2.0 / 0BSD |
| C (`c-official`) | The GNU C Reference Manual | `www.gnu.org/software/gnu-c-manual/gnu-c-manual.html` | GFDL-1.3-or-later |
| C++ (`cpp-official`) | ISO C++ Core Guidelines | `isocpp.github.io/CppCoreGuidelines/CppCoreGuidelines` | MIT |

管理入口是 `pada kb` 子命令：`status` 分别展示四语言同步状态、版本与块数；`sync <rust-official|python-official|c-official|cpp-official|all>` 显式同步（普通诊断绝不静默联网）；`search --language <rust|c|cpp|python> <query>` 本地离线检索。同步过程记录来源名称、官方 URL、版本（Last-Modified/ETag）、许可、同步时间和内容 SHA-256；下载与索引使用临时目录，全部成功后原子替换，失败不破坏已有索引；支持进度显示与协作式取消；有下载总大小、文档数量和单文档大小上限。

文档按标题层级切分（支持 mdBook/GNU/ISO `<h1..h4 id="...">` 与 Sphinx `<section id="..."><h2>`），每块记录来源 ID、文档 ID、章节标题、URL、anchor、版本与内容哈希；rustc 错误码页面与 Python 内置异常 `<dt id="IndexError">...<dd>` 定义块附带 `error_code` 标签。

检索是确定性三级流水（严格只加载当前语言的 `<source_id>/` 目录）：

1. 错误码或 Python 内置异常精确映射（如 Rust `E0382`、Python `ZeroDivisionError`/`IndexError`）；
2. 严格同语言的知识点策划映射（如 `Rust::Ownership`、`C::Pointers`、`Cpp::MemoryManagement`、`Python::DataStructures`）；
3. 本地 BM25 全文检索作为补充（含四语言高频中英文术语同义词扩展，先去重再截断）。

评分、去重（按文档 + anchor）和数量限制稳定确定，不依赖向量数据库或 embedding 服务。

诊断集成：任一语言诊断完成知识点映射后检索本语言知识库，推荐进入 Level 3 及以上提示（在 Level 1–2 保持隐藏，升级到 Level 3+ 时按需延迟检索并写入报告）、CLI 报告、Web 诊断卡片、Markdown 导出、概念课详情和会话历史。每条推荐展示资料标题、章节、官方链接（含 anchor）、相关性原因、来源与版本。推荐必须来自本地索引的真实记录；对应语言知识库未同步时基础诊断照常工作并提示 `pada kb sync <source_id>`；任何语言绝不查询或推荐其他语言知识库。历史轨迹记录检索查询、命中文档 ID 和评分，不复制整份文档。模型若使用知识库增强解释，只能引用本次检索返回的来源，程序侧对输出中的引用做校验。

### 2.10 新手学习闭环：`learn`、`notebook` 与 `practice`

在作业诊断的基础上，PADA 扩展了三个确定性优先的伴学模块，形成“概念学习 → 作业诊断 → 错题沉淀 → 间隔复习微练习”的完整闭环：

1. **概念学习、学习路径与预测实验（`src/learn/`，`pada learn` / `pada path`，Web `/api/learn/*`）**：
   - `content/lessons/{rust,c,cpp,python}.json` 提供 40 篇离线结构化概念课（Rust / C / C++ / Python 各 10 篇），每篇包含核心直觉、错误/正确对照示例、常见陷阱、前置依赖（`prerequisites`，经 `scripts/validate_content.py` 校验同语言 DAG 合法性）和 1–2 道 Predict-the-Output 实验题；严格遵守语言命名空间；
   - 支持按课程 ID、知识点名、错误码（如 `E0382`）或关键词检索；已同步对应语言官方知识库时自动融合本语言官方资料；
   - `src/learn/path.rs` 基于 `prerequisites` DAG 做确定性拓扑分层并结合 `KnowledgeProfile` 遗忘衰减掌握度，提供 `pada path [--language ...]` 与 Web `GET /api/learn/path` 阶段路径与下一步建议；
   - `pada learn lab <topic>` 与 Web 沙箱实验用真实工具链执行代码并分开呈现“预测是否正确”和“程序是否编译/运行成功”，答题结果以 `LearnQuiz` 事件写入 `KnowledgeProfile`。
   - 诊断与伴学全链路联动：导师模式 `/learn` 与 `/practice` 在 Level 3+（或 `FullEvidence`）下自动匹配当前诊断语言与知识点；Web 诊断右侧「继续学习」与错题本「同类练习 →」基于 `(language, knowledge_point_key)` 精确导航；逻辑错误（`LogicError`）由 `src/analysis/trace.rs` 严格按提示级别生成边界自检（Level 3）与输出差异观察及 3 步手推追踪引导（Level 4+）。

2. **自动错题本（`src/notebook/`，`pada notebook`，Web `/api/notebook/*`）**：
   - 持久化在 `<data_dir>/notebook/entries.json`；诊断出现编译或测试失败时按 `(language, assignment_title, error_category, error_code/summary)` 自动去重记录（`Open`），并在 `/recheck` 问题解决时自动标记 `Resolved`、保存修复前后代码与确定性行级 diff（LCS），同时向学习画像记录 `Resolved` 正向掌握证据；
   - 支持列出/按语言与状态筛选、为错题附加个人总结笔记（CLI `pada notebook note` / 导师模式 `/notebook` / Web）、从历史自动会话幂等回填（`pada notebook backfill`），以及导出为 Markdown 复习笔记。

3. **间隔复习与针对性微练习（`src/practice/`，`pada practice`，Web `/api/practice/*`）**：
   - `memory::KnowledgeProfile` 采用先衰减后更新的掌握度公式与动态遗忘半衰期 `stability_days`，按语言隔离生成复习队列（`due_for_review`）；
   - `content/drills/{rust,c,cpp,python}.json` 提供 40 道离线微练习（Rust / C / C++ / Python 各 10 题），均经 `scripts/validate_content.py` 结构校验与真实双验证沙箱（`starter_code` 必然失败 + `reference_solution` 必然编译通过且 100% 通过 `test_cases`）；
   - 启动练习时在隔离目录 `<data_dir>/practice/active/<drill_id>/` 生成 `problem.md` 与起始源码，绝不触碰学生真实作业文件；提交代码后由真实工具链判题，并按使用的提示级别权重更新 `KnowledgeProfile`；可选接入 LLM 生成同知识点变式题，变式题必须通过同样的双验证沙箱后才会展示给学生。

---

## 3. 系统架构图

### 3.1 总体模块与数据流

```mermaid
flowchart TB
    U[学习者] --> CLI[src/cli/ + main.rs<br/>启动引导、子命令、Raw TTY 补全、事件渲染]
    U --> WEB[src/web/ + web/<br/>本地 HTTP/SSE、CSRF、ES2022 模块化 UI]
    CLI --> APP[src/app/TutorSession<br/>进程内统一会话引擎与强类型 SessionEvent]
    WEB --> APP

    subgraph LEARN_LOOP[伴学闭环]
        LN[src/learn/<br/>40 篇离线概念课 + 沙箱实验]
        NB[src/notebook/<br/>自动错题本 + 前后 diff + 导出]
        PRX[src/practice/<br/>间隔队列 + 40 道双验证微练习]
    end

    CLI --> LEARN_LOOP
    WEB --> LEARN_LOOP
    APP --> NB

    subgraph INPUT[输入与配置]
        A[题目 Markdown]
        S[多语言单文件 / Cargo、CMake、Python 项目]
        T[stdin/stdout JSON 用例]
        C[config.toml / Profile / Toolchain / Budget]
        H[历史 Session]
        KB[四语言官方知识库<br/>严格隔离本地索引]
    end

    A --> APP
    S --> APP
    T --> APP
    C --> APP
    H --> APP

    APP --> WF[agent::workflow<br/>DiagnosticEngine]

    subgraph DET[确定性诊断核心]
        LB[languages<br/>rust / c / cpp / python 后端]
        CT[tools::compiler<br/>rustc / cargo check/build/test]
        NT[tools::native<br/>clang/gcc/cmake]
        PT[tools::python<br/>py_compile / pytest]
        PS[tools::process<br/>超时、取消、资源限制、沙箱]
        RN[tools::runner<br/>外部用例执行与判定]
        EP[analysis::error_parser<br/>rustc JSON / 文本诊断解析]
        NP[analysis::native_parser<br/>GCC/Clang 文本诊断解析]
        PP[analysis::python_parser<br/>SyntaxError / 回溯解析]
        CL[analysis::classifier<br/>错误分类与按语言知识点映射]
        HI[analysis::hint<br/>Level 1-5 基础提示]
        DF[analysis::diff<br/>跨轮稳定差异]
        KBX[kb<br/>官方资料同步、索引、BM25 检索]
    end

    WF --> LB
    LB --> CT
    LB --> NT
    LB --> PT
    CT --> PS
    NT --> PS
    PT --> PS
    WF --> RN
    RN --> PS
    CT --> EP --> CL
    NT --> NP --> CL
    PT --> PP --> CL
    RN --> CL
    CL --> KBX
    APP --> DF

    HI --> RP[report<br/>DiagnosticReport + DisclosureMode]
    DF --> RP
    KBX --> RP

    subgraph SEM[可选语义增强]
        CX[agent::context<br/>题目规则压缩与源码裁剪]
        TM[agent::test_analysis<br/>测试失败知识点映射]
        SH[agent::solution<br/>分层提示、缓存、结果校验]
        TG[tools::test_gen<br/>候选边界测试]
        LC[agent::llm<br/>OpenAI 兼容客户端 / SSE]
    end

    APP --> CX
    CL --> TM
    HI --> SH
    CX --> TM
    CX --> SH
    CX --> TG
    TM --> LC
    SH --> LC
    TG --> LC
    TM --> RP
    SH --> RP
    TG -. 经 Rust 校验后加入用例集 .-> T

    subgraph INFRA[Agent 基础设施]
        CFG[config<br/>Profile / Toolchain / Budget / EffortPolicy]
        PR[agent::progress + model_task<br/>进度 / 协作式 CancelToken]
        HS[history<br/>步骤、轨迹、恢复、回放]
        US[telemetry<br/>Token、成本、日/周/周期预算]
        MEM[memory<br/>遗忘衰减掌握度与复习调度]
        DS[storage<br/>统一本地数据目录与原子写盘]
    end

    C --> CFG --> LC
    APP --> PR
    CT --> HS
    RN --> HS
    LC --> HS
    LC --> US
    APP --> MEM
    LEARN_LOOP --> MEM
    HS --> DS
    US --> DS
    MEM --> DS
    NB --> DS
    RP --> DS
    RP --> OUT[终端 / Web SSE / Markdown]
    DS --> OUT
```

图中的实线表示当前诊断主流程，虚线表示生成测试必须先经过结构校验、再由真实程序执行，不能直接成为结论。模型分支整体是可选的；移除 `SEM` 后，编译、测试、Level 1–4 基础提示、报告和多轮差异仍然可以工作。

### 3.2 模块职责

| 模块 | 核心职责 | 明确不负责 |
|---|---|---|
| `main.rs` + `cli/` | 极薄 CLI 入口、参数解析、终端 Raw TTY 补全、非阻塞取消监听和事件渲染 | 诊断业务状态机、Web HTTP 适配 |
| `app/` | 进程内 `TutorSession`、强类型 `SessionEvent`/`EventSink`、工具链 `doctor` 检查 | 具体 CLI 排版或浏览器 DOM |
| `web/` (`src/web/` + `web/`) | 本地 HTTP/SSE 事件流、`EmbeddedServer`、CSRF 防护、带外取消、REST API 与模块化 ES2022 前端（含 `desktop.js`） | 复制诊断、提示、配置或判题逻辑 |
| `desktop/` | 独立 Tauri 2 跨平台桌面端工程（`src-tauri/` + 多平台图标），隔离根 CLI 依赖并桥接原生对话框、拖放与外链打开 | 复制诊断业务逻辑或直接修改学生代码 |
| `learn/` | 40 篇离线多语言概念课加载、按错误码/关键词检索、同语言知识库融合、真实沙箱预测实验 | 修改学生作业源码 |
| `notebook/` | 自动错题采集、去重、修复前后行级 diff、笔记、历史回填与 Markdown 导出 | 编译判题与模型提示 |
| `practice/` | 间隔复习推荐、40 道离线微练习目录、隔离工作区管理、双验证沙箱与可选变式生成 | 修改学生真实作业目录 |
| `content/` + `scripts/` | 离线课程与微练习 JSON 数据（`content/{lessons,drills}/`）与 Python 静态校验脚本（`scripts/validate_content.py`） | 运行时确定性核心逻辑 |
| `language.rs` | `Language` 枚举、扩展名/清单文件识别与歧义拒绝 | 工具链探测与执行 |
| `languages` | 各语言后端：工具链探测、检查、构建、目标发现、原生测试、诊断解析、知识点映射、源码上下文 | 提示分级、报告格式、模型调用 |
| `models.rs` | `Assignment`、`TestResult`、`Diagnostic`、`ErrorCategory`、`KnowledgePoint`（带语言命名空间）、`HintLevel` 等跨模块领域类型 | IO、网络和工作流 |
| `agent::workflow` | 统一多语言提交，通过语言后端编排编译、测试与重复验证 | CLI 展示和模型提示生成 |
| `tools::compiler` | 构造 rustc/Cargo 命令，收集编译输出、Cargo artifact 和原生测试结果 | 解释错误含义 |
| `tools::native` | 构造 clang/gcc/cmake 命令，收集 C/C++ 编译输出、CMake 目标与产物 | 解释错误含义 |
| `tools::python` | 构造 python3 命令（py_compile、运行入口、pytest），收集解释器输出 | 解释错误含义 |
| `kb` | 四语言官方资料同步、切块索引、严格隔离确定性检索、来源与版本记录 | 诊断判断、网络代理、embedding |
| `tools::runner` | 向学生程序传入 stdin、捕获输出、按退出状态与 stdout 判定用例 | 推断算法原因 |
| `tools::process` | 所有子进程共享的超时、输出、资源、沙箱和回收策略 | Rust 诊断语义 |
| `analysis::error_parser` | 将 rustc/Cargo JSON 或文本转换为结构化诊断 | 教学表达 |
| `analysis::classifier` | 确定性错误分类、错误码/消息到知识点映射 | 生成完整修复 |
| `analysis::hint` | 提示等级转换和每级基础内容 | 网络模型调用 |
| `analysis::diff` | 捕获轮次快照并比较问题、测试状态变化 | 重新执行代码 |
| `agent::context` | 压缩题目规则，按策略和错误位置选取源码 | 判断程序对错 |
| `agent::test_analysis` | 可选地把黑盒失败映射到受限知识点，并校验模型 JSON | 改变测试执行事实 |
| `agent::solution` | Level 3–5 模型增强、批处理、缓存、锚点和完整性校验 | Level 1–2 事实判断、源文件写入 |
| `agent::llm` | OpenAI Chat Completions 兼容请求、reasoning 适配、SSE 流解析、usage 提取 | 决定预算或工作流状态 |
| `tools::test_gen` | 构建边界测试请求并解析、限制、保存候选 JSON | 宣布候选测试或提交正确 |
| `config` | 模型 profile、输出上限、reasoning 协议、诊断深度策略与配置向导 | 硬编码具体模型服务 |
| `history` | 会话上下文、步骤、工具轨迹、决策、模型交换、保存/加载/回放 | 回放时重新执行外部动作 |
| `telemetry` | API usage 记录、单次/会话/历史累计、成本和预算阻断 | 本地猜测精确 Token 数 |
| `report.rs` | 终端文本、分页/颜色、Markdown 报告 | 诊断和提示决策 |
| `storage.rs` | 统一管理配置、报告、自动会话、导出会话和用量文件 | 领域分析 |
| `memory` | 遗忘衰减掌握度（先衰减后更新 + 动态半衰期）、按语言隔离摘要与间隔复习调度 | 直接修改学生源码 |

### 3.3 主流程时序

```mermaid
sequenceDiagram
    actor User as 学习者
    participant CLI
    participant Engine as DiagnosticEngine
    participant Tool as Compiler / Runner
    participant Analysis as Parser / Classifier / Hint
    participant Model as 可选 LLM
    participant Store as Session / Usage / Report

    User->>CLI: 题目 + 多语言单文件/项目 + 可选测试
    CLI->>Store: 保存可恢复检查点
    CLI->>Engine: DiagnosisRequest（含语言与工具链）
    Engine->>Tool: 按语言后端调用 rustc/cargo、clang/gcc、cmake 或 python3
    Tool-->>Engine: CompileOutput

    alt 编译/语法检查失败
        Engine->>Analysis: 按语言解析诊断、分类、映射知识点
        opt 对应语言知识库已同步且 Level 3+
            Analysis->>Analysis: 本语言本地知识库检索（错误码/异常→策划→BM25）
        end
        Analysis-->>CLI: 编译诊断、基础提示与官方资料推荐
    else 编译成功且策略允许测试
        Engine->>Tool: 原生测试（cargo test/ctest/pytest）和/或外部用例
        Tool-->>Engine: Vec<TestResult>
        Engine->>Analysis: 失败分类与基础提示
        Analysis-->>CLI: 测试诊断
    end

    opt Level 3-5 且模型已配置且预算可用
        CLI->>Model: 受限上下文 + 确定性证据 + 允许引用的官方来源
        Model-->>CLI: 流式内容 + finish_reason + usage
        CLI->>CLI: JSON/编号/锚点/完整性/引用校验
    end

    CLI->>Store: 工具轨迹 + 决策 + 用量 + 报告
    CLI-->>User: 当前等级诊断
    User->>CLI: 修改代码后 recheck
    CLI->>Engine: 重新编译与测试
    CLI->>Analysis: 新旧 DiagnosisSnapshot 比较
    Analysis-->>User: 已解决 / 仍存在 / 新出现 / 测试变化
```

### 3.4 关键数据结构

| 类型 | 关键字段 | 架构作用 |
|---|---|---|
| `Assignment` | `title`, `description` | 题目语义上下文；不参与编译事实判断 |
| `SubmissionTarget` | `SingleFile { language, path }`、`CargoProject`、`CMakeProject { language, root, selected_target }`、`PythonProject { root, entry }` | 用枚举保证提交模式互斥，决定语言后端与工具链路径 |
| `ExecutionLimits` | sandbox、编译/运行超时、内存、进程数、输出上限 | 从 CLI 一次性传入确定性执行层 |
| `CompileOutput` | `success`, `stdout`, `stderr`, `exit_code` | 保留一次工具执行的原始事实；学生代码编译失败是正常结果而非 PADA 自身错误 |
| `Language` | `Rust`, `C`, `Cpp`, `Python` | 所有公共结构的语言归属；缺失时按 serde 默认回退 Rust，保证旧会话兼容 |
| `CompilerDiagnostic` | `language`, `tool`, `severity`, `code`, `message`, `location`, `spans`, `children` | 错误分类、位置展示和模型锚点的在所有语言间统一的编译证据对象 |
| `KnowledgePoint` | `Rust(RustKnowledgePoint)`、`C(..)`、`Cpp(..)`、`Python(..)` | 知识点的语言命名空间；Rust 变体序列化为历史同名字符串，旧学习画像可直接加载 |
| `KbRecommendation` | 标题、章节、URL、anchor、相关性原因、来源、版本 | 报告、Web 与历史共用的官方资料推荐模型，只由本地索引产生 |
| `DiagnosticSpan` | 文件、起止行列、主/次标记、标签、高亮、建议替换 | 区分根因位置和关联位置，约束模型不能虚构引用 |
| `TestCase` | `name`, `input`, `expected_output` | stdin/stdout 黑盒测试契约 |
| `TestResult` | `passed`, `actual_output`, `expected_output`, `runtime_error` | 统一 Cargo 测试和外部用例的可观察结果 |
| `Diagnostic` | `category`, `knowledge_points`, `confidence` | 将原始证据归一化为教学分类；置信度表达映射确定程度 |
| `ErrorCategory` | `CompileError`, `LogicError` | 面向初学者的稳定顶层分类；panic 等细节保留在运行证据中 |
| `KnowledgePoint` | 所有权、借用、生命周期、Trait、迭代器、Option 等有限枚举 | 防止模型产生不可控标签，并作为提示与未来学习画像的连接点 |
| `HintLevel` / `Hint` | 五级枚举 + 当前内容 | 由程序保证不会发生非法提示级别 |
| `DiagnosticReport` | 编译条目、测试条目、测试总览、`DiagnosisDiff` | 聚合终端和 Markdown 共用的展示模型 |
| `DiagnosisSnapshot` / `DiagnosisDiff` | 稳定编译指纹、测试状态及六类差异 | 支持 `recheck` 教学闭环 |
| `ModelConfig` / `EffortPolicy` | endpoint、上下文、reasoning、价格；源码范围、测试与验证次数 | 分离服务配置与每轮执行策略 |
| `LlmResponse` | 内容、输入/输出 Token、模型、finish reason、耗时 | 同时服务内容校验、用量统计和轨迹审计 |
| `Session` / `SessionStep` | 上下文、输入、工具调用、决策、模型交换、用量 | 恢复、历史查看和非重执行回放 |
| `UsageRecord` / `UsageTracker` | 单次 usage、会话/历史累计、预算、已提交记录数 | 避免重复计费，并在后续模型调用前阻断超预算请求 |

核心关系可以简化为：

```text
Assignment + SubmissionTarget + ExecutionLimits
                    │
                    ▼
            DiagnosticEngine ── LanguageBackend（rust / c / cpp / python）
          ┌─────────┴─────────┐
          ▼                   ▼
 CompilerDiagnostic         TestResult
          └─────────┬─────────┘
                    ▼
              Diagnostic
          + HintLevel → Hint
                    ▼
            DiagnosticReport
          ┌─────────┴─────────┐
          ▼                   ▼
      SessionStep         Markdown / CLI
          │
          └── LlmExchange ── UsageRecord（仅可选模型路径）
```

### 3.5 持久化布局与信任边界

默认数据目录为 `~/.pada`，可由 `--data-dir` 或 `PADA_HOME` 覆盖：

```text
.pada/
├── config.toml        # Model Profile + [toolchain] + [budget]（Unix 0600 原子写入）
├── reports/
├── sessions/
│   ├── auto/          # 最近自动会话，当前上限 20
│   └── exported/
├── usage/
│   └── history.json   # 含 UTC 按日/按周统计，读-改-写原子持久化
├── kb/
│   └── <source_id>/   # 四语言各自独立的知识库索引与文档块（rust/python/c/cpp-official）
├── learning/
│   └── profile.json   # 按语言隔离的知识掌握度与复习半衰期
├── notebook/
│   └── entries.json   # 自动错题本（含前后源码 diff 与个人笔记）
└── practice/
    └── active/        # 隔离微练习工作区（绝不触碰学生作业目录）
```

系统有三条信任边界：

1. **学生代码不可信**：PADA 可以读取源码用于诊断上下文，但绝不在自身进程内执行它；编译和运行只能经过受控子进程层。
2. **模型内容不可信**：必须通过 Rust 结构校验和证据校验；模型不能决定编译/测试是否成功。
3. **本地会话含敏感上下文**：会话可能包含题目、源码、工具输出和模型交互，应由用户控制数据目录权限；API key 只属于模型配置，不应复制到报告或轨迹摘要。

---

## 4. 技术选型

### 4.1 总体原则

PADA 是本地、顺序交互为主的 CLI 与低并发 Web 工具，而不是多用户云服务。技术选型优先考虑：编译期约束、少量依赖、可测试的确定性逻辑、清晰的资源生命周期，以及在没有模型和外部网络时仍可运行。项目自身使用 Rust 2024 edition；当前 `CompilerTool` 编译学生单文件时默认使用 Rust 2021 edition，可通过库接口调整。

### 4.2 Rust crate 选择

| 模块/需求 | 关键 crate | 选择原因 | 约束与取舍 |
|---|---|---|---|
| CLI 参数与子命令 | `clap 4` + `derive` | 通过 Rust 类型声明交互启动、`diagnose/resume/history/replay/config/doctor/web`、命令别名、互斥参数组、范围校验和帮助文本；解析错误在进入业务流程前暴露 | `main.rs` 仍需负责较多交互编排，但参数合法性无需手写字符串分支 |
| 本地 Web 服务 | `std::net` + 线程 | 无额外 Web 框架依赖；页面和 JSON API 只做同源 CLI 会话适配，所有确定性业务仍走原工作流 | 面向本机低并发使用，不提供认证、TLS、多用户隔离或公网部署能力 |
| 领域数据序列化 | `serde 1` + `derive` | 同一组类型可用于测试文件、会话、模型消息、用量和配置；枚举与默认字段支持历史格式演进 | 持久化结构变更时仍需显式考虑向后兼容和 `#[serde(default)]` |
| JSON | `serde_json 1` | rustc/Cargo JSON、模型请求/响应、SSE 数据、测试用例、会话和用量都以 JSON 为共同边界 | 对外部 JSON 先反序列化再做领域校验，不能把“能解析”当成“可信” |
| TOML 配置 | `toml 0.8` | 命名 profile 适合人类编辑；endpoint、价格、reasoning 和输出上限比 JSON 更易维护 | API key 当前为本地明文，安全依赖文件权限，不等同于系统密钥库 |
| HTTP / 模型调用 | `ureq 2` + `json` | 阻塞式 API 与当前同步 CLI 模型匹配，无需引入 Tokio；支持复用 Agent、JSON 请求和读取流式响应 | 不以大规模并发为目标；交互取消通过工作线程、channel 和原子标志补充 |
| 统一错误 | `thiserror 2` | `PadaError` 能区分 IO、编译工具故障、运行、文件、解析、配置、LLM 和取消，并通过 `#[from]` 保留底层原因 | 学生代码编译失败保存在 `CompileOutput`，不能误用 `Err` 表示正常诊断结果 |
| 进度显示 | `indicatif 0.17` | 提供终端进度条与可替换的 `ProgressReporter`；测试可使用 `SilentProgress` | 非 TTY 场景应输出稳定文本或静默，不能依赖动画表达关键结果 |
| 临时产物 | `tempfile 3` | `TempDir` 通过 RAII 保证单文件二进制和 Cargo target 生命周期正确、退出时清理 | 需要把 `TempDir` 保存在 `CompiledSubmission/CargoBuildOutput` 中，防止二进制使用前提前删除 |
| Unix 进程与终端控制 | `libc 0.2` | 提供 `setpgid/kill/setrlimit/poll/termios`，实现进程组回收、资源限制、取消输入检测和报告分页按键 | 平台相关代码必须使用 `cfg` 隔离；Linux/WSL2 是主要验证环境，其他平台能力会降级 |
| 中文终端排版 | `unicode-width 0.2` | 按显示宽度而非 UTF-8 字节数对齐知识画像等终端文本 | 只影响展示，不参与领域判断 |

### 4.3 标准库承担的关键能力

没有必要为每个基础问题引入异步或框架依赖：

- `std::process::Command` 启动 rustc、Cargo、bubblewrap 和学生程序；
- `std::thread` 同时写 stdin、排空 stdout/stderr，并承载可取消的模型请求；
- `std::net::TcpListener` 承载本地 Web 页面和会话 API；
- `std::sync::{Arc, OnceLock, atomic, mpsc}` 实现 HTTP client 复用、取消信号和流式事件传递；
- `std::time` 实现墙钟超时、阶段耗时和 Unix 时间戳；
- `std::fs` 与 `PathBuf` 管理本地配置、报告和历史。

这种选择保持了 CLI 与本地 Web 的部署体积和心智负担，也符合当前低并发、单用户工作流。若未来扩展为多用户服务、远程部署或并行批量评测，再评估异步 runtime、认证和服务端隔离，而不是提前把当前实现复杂化。

### 4.4 外部工具选择

| 外部工具 | 用途 | 为什么采用 |
|---|---|---|
| `rustc` | Rust 单文件编译与结构化错误输出 | 它是 Rust 语言事实的权威来源，JSON 诊断包含错误码和精确 span |
| Cargo | Cargo 项目检查、构建、artifact 发现和原生测试 | 遵循真实项目的 feature、依赖、target 和 test harness 行为，避免 PADA 重建一套不完整的构建系统 |
| Clang / GCC | C 与 C++ 单文件编译、CMake 项目构建 | 系统事实上的 C/C++ 编译器；文本诊断含位置、级别、消息；优先 Clang（默认开启列号），可配置路径与语言标准（`--cc`、`--cxx`、`--c-std`、`--cpp-std`） |
| CMake | C/C++ 多文件项目检查与构建 | 遵循真实项目的构建系统；目标有歧义时要求显式 `--target`，不猜测 |
| `python3` | Python 语法检查（`py_compile`）、入口运行与可选 pytest | 解释器是 Python 语义的权威来源；路径可配置（`--python`），默认探测 `python3` |
| pytest（可选） | Python 项目原生测试 | 检测到且项目声明或用户要求时运行；不可用时给出清晰、可操作的提示 |
| bubblewrap（可选，Linux） | 文件系统只读视图、隐藏用户目录、网络与命名空间隔离 | 单进程、无守护服务，适合本地 CLI；通过 `auto/required/off` 明确可用性与降级策略 |

PADA 不自行下载编译器、解释器、依赖或学生项目依赖。沙箱中网络被隔离，Cargo 第三方依赖应由用户先在可信环境准备。bubblewrap 也不是 crate 依赖，系统未安装时 `auto` 会警告降级，`required` 会拒绝执行。工具不存在时诊断返回明确的环境错误，而不是把“未安装”当作成功。

### 4.5 验证策略

技术选型必须由自动测试兜底。当前测试按能力拆分为语言识别、编译器（rustc/cargo、clang/gcc/cmake、python3/pytest）、解析与分类、提示、运行器、工作流、LLM、配置、历史、进度、用量、报告、交互、存储、知识库和端到端测试；真实错误样例放在 `tests/fixtures/{rust,c,cpp,python}/`，并配有双评测集回归基线：Rust 40 例（`evals/dataset/` + `tests/eval_regression_tests.rs`）与 C/C++/Python 24 例（`evals/multilang_dataset/` + `tests/multilang_eval_tests.rs`），验证根因准确率、跨语言零泄漏、Level 2 源码行片段命中率、Level 1–3 严格逐级隐藏、对话金标拦截与修复推进率。

单元测试不依赖开发机安装 GCC、Clang、CMake、Python 或网络：语言后端测试通过可注入的假工具脚本和小型知识库 fixture 驱动；真实工具链集成测试先检测环境，不可用时显式跳过或单独标记，不静默当作成功。

提交前的基线验证命令为：

```bash
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-targets --no-fail-fast
node --test web/tests/*.test.mjs
python3 scripts/validate_content.py
```

其中确定性逻辑——错误码映射、语言识别、测试判定、提示级别、状态转换、配置 profile、Token/成本/预算、知识库检索排序和模型输出校验——必须优先拥有单元测试；涉及真实工具链的数据流再由 fixture 与集成测试覆盖。
`examples/reading_group_student.rs` 是故意有错的学生提交，Cargo 配置关闭了 example 自动发现，使它仅作为 PADA 的诊断输入，不阻断项目自身的全目标构建。
