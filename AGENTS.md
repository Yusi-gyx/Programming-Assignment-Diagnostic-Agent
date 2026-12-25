# AGENTS.md

## 项目说明

本项目是一个面向**编程学习**的编程作业诊断 Agent，可诊断 Rust、C、C++ 和 Python 作业。

目标不是默认替用户修好代码，而是通过编译、测试、错误分析、知识点映射和分层提示，帮助用户理解：

> 代码为什么错，以及自己没有掌握什么知识。

进行较大的功能开发或架构修改前，应先阅读 `DESIGN.md`。若实现与设计不一致，以 `DESIGN.md` 为准，并同步更新相关文档。

---

## 当前范围

支持四种语言的编程作业诊断，交互形式为 CLI、本地 Web 与跨平台 Tauri 2 桌面应用（Windows / Linux / macOS）：

- Rust：`.rs` 单文件与 Cargo 多文件项目（rustc JSON / artifact / cargo test）
- C：`.c` 单文件与 CMake 项目（Clang 或 GCC，可配置编译器、语言标准与 `--sanitize auto|ubsan|address|off`）
- C++：`.cc/.cpp/.cxx` 单文件与 CMake 项目（Clang++ 或 G++，独立后端模式，支持次要 `note:` span、源码行片段补全与 Sanitizer）
- Python：`.py` 单文件与显式入口的项目（py_compile 语法检查、源码行补全、统一 Traceback 运行时分级诊断、可选 pytest）

跨语言通用能力：

- 读取题目和学生提交，确定性识别语言；歧义时拒绝猜测并要求显式指定
- 调用对应工具链做语法/编译检查、构建和目标发现；C/C++ 单文件默认开启轻量 UBSan（`--sanitize auto`）捕获越界/空指针/溢出并在工具链不支持时透明回退
- 解析编译错误与运行期错误（Python Traceback + C/C++ UBSan/ASan），自动补全源码行片段并映射到**带语言归属**的知识点
- 四种语言均可执行外部 stdin/stdout 用例，共用超时、取消、输出限制和沙箱层（仅显式 `--sanitize address` 时放宽学生进程 `RLIMIT_AS` 虚拟内存上限）
- 诊断、分层提示（默认严格逐级隐藏 `DisclosureMode::Progressive`，可由 `--show-evidence`/`/evidence` 切换 `FullEvidence`）、诊断报告、自动生成边界测试、多轮提示交互、Markdown 报告导出
- 进程内 `TutorSession` + 强类型 `SessionEvent` 架构：CLI、本地 Web（HTTP SSE + `Last-Event-ID` + 带外 `/cancel` + CSRF 防护 + 模块化 `web/` ES2022 前端）与 Tauri 2 跨平台桌面端（`desktop/src-tauri/`，进程内绑定 `127.0.0.1:0` 随机回环端口，复用 `web/` 并桥接原生文件/目录/保存对话框、拖放、外链系统浏览器打开与源码保存自动提醒）共享单一事实来源
- 四语言本地官方知识库（`rust-official`、`python-official`、`c-official`、`cpp-official`，支持 `pada kb sync <source|all>` 与 `pada kb search --language`），严格按语言隔离，诊断与概念学习时离线检索（错误码/Python 内置异常精确映射 → 同语言策划映射 → BM25 + 中英同义词）并把权威资料推荐进 Level 3+ 提示
- 面向编程新手的学习闭环：
  - `pada learn` / `pada path`：40 篇多语言离线概念课（`content/lessons/*.json`，Rust/C/C++/Python 各 10 篇）、错误码/关键词检索、基于 `prerequisites` DAG 与掌握度的分语言学习路径、真实工具链沙箱 Predict-the-Output 实验
  - `pada notebook`：自动错题本（`<data_dir>/notebook/entries.json`），记录修复前后行级 diff、个人笔记、历史回填、同类练习联动和 Markdown 导出
  - `pada practice`：基于遗忘衰减与动态半衰期的间隔复习队列、40 道双验证离线微练习（`content/drills/*.json`，Rust/C/C++/Python 各 10 题）、隔离工作区判题（通过后联动提醒待巩固错题 `/recheck`）与可选双验证 LLM 变式题
  - 逻辑错误手推追踪（`src/analysis/trace.rs`）：严格遵循 `DisclosureMode`，Level 3 展示语言边界自检，Level 4+ 展示确定性输出差异观察与 3 步手推追踪清单

以下 Agent 基础设施也属于强制实现项：

- **R3 模型配置**：endpoint、API key（Unix `0600` 原子写入 + 主机变更保护）、上下文长度、reasoning、价格、profile 切换，以及 `[toolchain]` 与 `[budget]`（会话/周期/日/周）配置
- **R4 进度与打断**：长任务实时展示进度，并支持协作式取消（CLI 非阻塞取消监听 + Web 带外 `/cancel`）
- **R5 历史与轨迹**：保存、加载、回放会话及工具调用轨迹
- **R6 Token 与成本**：统计每次调用、会话累计和历史/按日/按周累计用量，并支持预算中断

后续扩展方向：

- 更多进阶学习路径与项目脚手架模板
- 更丰富的多文件项目（CMake / Python 包）评测样例

不要扩展到 Java、JavaScript、Go 等其他语言。

---

## 核心设计原则

### 1. 确定性逻辑优先由程序完成

以下内容不应主要依赖 LLM：

- 编译与运行
- 测试执行与结果判断
- 各语言编译器/解释器错误解析
- 状态管理
- 错误分类
- 知识点映射
- 知识库检索与排序
- 提示级别控制
- 掌握度等数值计算
- Token / 成本 / 预算计算

LLM 主要负责：

- 理解题目语义
- 辅助生成测试
- 处理复杂语义判断
- 将诊断结果转换为自然语言提示

原则：

> 能可靠由程序判断的内容，优先由程序判断；LLM 只处理需要语义理解的部分。模型不可决定编译或测试结果，也不可虚构知识库引用。

### 2. 教学优先，不默认直接修复

默认工作流：

```text
发现问题
→ 收集编译器 / 测试 / 运行期 Sanitizer & Traceback 证据
→ 判断错误类型
→ 映射带语言归属的知识点
→ 检索同语言本地官方知识库（已同步时）
→ 按用户选择的提示级别给出指导
→ 用户自行修改
→ 根据修改结果继续诊断
```

提示级别：

1. 错误类别
2. 错误位置（含源码行片段）
3. 相关知识点（同步后附带同语言官方文档推荐）
4. 修改方向
5. 参考方案

除非用户明确要求，或提示已进入最高级别，否则不要默认直接给出完整正确代码。

### 3. 语言无关核心 + 语言后端

诊断工作流、提示分级、报告、历史、预算等核心是语言无关的；语言特有逻辑
（工具链探测、编译/语法检查、构建、目标发现、原生测试、诊断解析、知识点映射、源码上下文收集）
必须放在对应语言后端中，不要通过散布的 `if language == ...` 实现多语言。

知识点带语言命名空间（`Language` + 每语言知识点枚举），不得把 Rust 的
Ownership/Borrowing 用于 C/C++/Python，反向亦然。

确定性核心实现以 Rust 为主；项目不再局限于纯 Rust 文件：本地 Web 前端采用模块化原生 ES2022 JS/CSS/HTML（`web/`，配合 `node --test` 单测），离线课程与微练习数据采用结构化 JSON（`content/`）并由 Python 静态校验脚本（`scripts/validate_content.py`）保障完整性，但不得拆散 Rust 侧核心确定性诊断与判题逻辑。

不要自行下载编译器、解释器或学生项目依赖；工具不可用时返回明确的环境诊断，
不得 panic。

---

## 项目结构

当前设计建议：

```text
src/
├── lib.rs
├── main.rs            # 极薄入口，仅委派至 cli::run()
├── app/               # 进程内 TutorSession、强类型 SessionEvent、doctor 检查
├── cli/               # CLI 参数解析、Raw TTY 补全、非阻塞取消、事件渲染
├── web/               # 本地 HTTP/SSE 服务、CSRF 安全校验、REST API、静态资源嵌入
├── learn/             # 多语言离线概念课目录、错误码/KB 融合与沙箱预测实验
├── notebook/          # 自动错题本持久化、行级 diff、历史回填与 Markdown 导出
├── practice/          # 间隔复习调度、离线微练习目录、隔离工作区与双验证沙箱
├── language.rs        # Language 枚举与确定性语言识别
├── languages/         # 语言后端（rust/c/cpp/python）
├── analysis/          # 解析、分类、提示、diff（语言无关入口 + 各语言解析器）
├── tools/             # compiler(rustc/cargo)、native(clang/gcc/cmake)、python、process、runner
├── kb/                # 四语言官方知识库（同步、索引、BM25 检索、严格语言隔离）
├── agent/
├── memory/
├── config/
├── history/
├── telemetry/
└── ...
web/                   # 原生 ES2022 前端（index.html、styles.css、js/*.js、js/desktop.js、tests/*.test.mjs）
desktop/               # 独立 Tauri 2 跨平台桌面端工程（src-tauri/ 与多平台图标，隔离根 CLI 依赖）
content/               # 离线结构化课程（lessons/*.json）与微练习（drills/*.json）
scripts/               # validate_content.py 等辅助校验脚本
```

测试：

```text
tests/
├── compiler_tests.rs              # rustc/cargo（真实工具链，环境检测后跳过）
├── native_compiler_tests.rs       # clang/gcc/cmake（同上）
├── python_tests.rs                # python3/pytest（同上）
├── language_tests.rs              # 语言识别与歧义拒绝
├── kb_tests.rs                    # 知识库（固定小 fixture，不依赖公网）
├── progressive_disclosure_tests.rs# 默认严格逐级隐藏与 /evidence 切换
├── web_tests.rs                   # SSE、Last-Event-ID、带外取消、CSRF 与伴学 API
├── learn_tests.rs                 # 40 篇概念课与四语言沙箱实验
├── notebook_tests.rs              # 错题自动采集、前后 diff、回填与导出
├── practice_tests.rs              # 间隔复习与全部 40 道微练习真实双验证
├── eval_regression_tests.rs       # Rust 40 例评测回归基线（evals/dataset/）
├── multilang_eval_tests.rs        # C/C++/Python 24 例多语言评测基线（evals/multilang_dataset/）
└── fixtures/
    ├── rust/   # 所有权、借用、Option、迭代器、Cargo 项目等
    ├── c/      # 语法、指针、可运行程序、失败用例、CMake 项目
    ├── cpp/    # 模板、标准库错误、可运行程序
    └── python/ # SyntaxError、IndentationError、运行时异常、输出不符
```

要求：

- `main.rs` 保持极薄入口，只调用 `cli::run()`
- CLI 与 Web 共享 `app::TutorSession`，不要在 UI 层复制核心诊断/判题/提示逻辑
- 模块职责应清晰
- 语言相关逻辑应尽量与通用 Agent 逻辑分离，但避免无必要的复杂抽象

---

## Rust 编码要求

优先使用：

- `struct` 表示领域对象
- `enum` 表示有限状态与分类
- `trait` 表示确实需要替换的行为
- `Result<T, E>` / `Option<T>` 进行错误处理

避免：

- 无必要的 `unwrap()` / `expect()`
- 用大量无语义的 `String` 代替领域类型
- 超长函数和过深嵌套
- 为使用某个 Rust 特性而制造复杂结构
- 大规模一次性重构

优先选择简单、清晰、可测试、符合当前需求的实现。

---

## 测试要求

重要的确定性逻辑应添加测试，尤其包括：

- rustc 错误代码解析与映射
- 错误分类
- 知识点映射
- 测试结果判断
- 提示级别变化
- 状态转换
- 输入解析
- Token / 成本 / 预算逻辑
- 配置 profile 切换

新增功能时：

1. 优先考虑是否可以写单元测试
2. 修改已有行为时检查相关测试
3. 不要为了让测试通过而删除有效测试
4. 需要真实 Rust 程序样例时，优先放入 `tests/fixtures/rust/`

---

## R3 ~ R6 实现约束

### R3 模型配置

应支持配置文件和 CLI 设置入口。

配置至少包括：

- API Endpoint
- API Key
- 上下文长度
- reasoning 开关
- 输入 / 输出 token 单价
- 命名 profile

不要把模型配置硬编码在业务逻辑中。

### R4 进度与取消

执行时间可能超过 3 秒的任务，应展示具体进度，而不是只显示“处理中”。

CLI 可使用 `indicatif` 等方式展示进度。

长任务和子进程应支持协作式取消，并尽量安全释放资源。

### R5 历史与轨迹

应记录：

- 每一步输入
- 工具调用及参数
- 工具输出
- Agent 决策依据

历史应支持保存、加载和回放。

### R6 Token 与成本

Token 数应优先直接读取 API 响应，不做本地估算。

系统应支持：

- 单次调用统计
- 当前会话累计
- 历史累计
- 成本换算
- 会话或周期预算
- 达到预算后阻止后续调用

---

## 修改设计时

如果修改涉及以下内容，应检查并同步更新 `DESIGN.md`：

- V1 / V2 功能范围
- 核心架构
- 核心数据结构
- Agent 工作流
- 模块划分
- 语言后端设计
- 知识库设计
- R3 ~ R6 基础能力

不要让实现和设计文档长期明显不一致。

---

## 多语言官方知识库约束

- 知识库是本地、可版本化、可追溯、诊断时离线可用的；诊断不得临时联网，LLM 不得凭记忆生成资料链接
- 支持四套官方来源，各自独立存储在 `<data_dir>/kb/<source_id>/`：
  - `rust-official`：The Rust Programming Language、Rust Reference、rustc Error Index（MIT OR Apache-2.0）
  - `python-official`：Python 3 Built-in Exceptions 与 Official Tutorial（PSF-2.0 / 0BSD）
  - `c-official`：The GNU C Reference Manual（GFDL-1.3-or-later）
  - `cpp-official`：ISO C++ Core Guidelines（MIT）
- 同步、状态查看和检索是显式命令（`pada kb status`、`pada kb sync <source_id|all>`、`pada kb search --language <lang> <query>`）；写入数据目录，不污染源码仓库
- 下载和索引用临时文件 + 原子替换；失败不得破坏已有索引
- 检索是确定性方法：错误码/Python 内置异常精确映射 → 严格同语言知识点策划映射 → 本地 BM25 全文检索（含中英文术语同义扩展），稳定评分、去重和数量限制；不依赖向量数据库或外部 embedding 服务
- 推荐必须来自本地索引中的真实记录；对应语言知识库未同步时基础诊断照常工作并提示初始化方法
- 严格按语言隔离：任何语言的诊断与概念课都只查询本语言索引，绝不跨语言推荐资料
- 历史轨迹记录检索查询、命中文档 ID 和评分，不复制整份文档进会话

---

## 当前开发顺序

1. 项目结构与语言无关核心数据结构（Language、CompilerDiagnostic、知识点命名空间）
2. 语言后端与 Rust 后端迁移（保持全部现有回归通过）
3. C / C++ 单文件诊断、运行和外部测试
4. Python 单文件诊断、运行和外部测试
5. CMake、Python 项目入口和可选原生测试
6. CLI、Web、doctor、报告、历史、LLM 与测试生成的语言接入
7. Rust 官方知识库同步、索引、管理命令与检索
8. 知识库推荐接入提示、报告、Web 和历史
9. fixture、单元测试、集成测试、端到端测试和文档

非目标：Java/JS/Go 支持、云端知识库服务、强制 embedding、自动修改学生代码、自动下载工具链。
