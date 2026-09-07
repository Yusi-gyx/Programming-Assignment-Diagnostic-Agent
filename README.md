# PADA — Rust 编程作业诊断 Agent

PADA（Programming Assignment Diagnostic Agent）是一个面向编程学习的 Rust CLI。它把编译器错误、程序测试结果和可选的大模型语义分析组合成分层提示，帮助学习者理解：

> 代码为什么错，以及自己还没有掌握什么知识。

PADA 默认不会替用户直接修好代码，而是先展示可验证的编译与测试证据，再逐步给出错误类别、位置、知识点、修改方向和参考方案。当前只支持 Rust，可处理单文件提交和 Cargo 多文件项目。

## 项目状态

当前开发阶段项目核心 CLI 已可使用。当前实现包括：

- 使用 `rustc` 编译 Rust 单文件；检查、构建和测试 Cargo 项目，并解析可执行产物
- 解析 rustc/Cargo JSON 诊断的主次位置、标签和 note/help，分类错误并映射常见 Rust 知识点
- 运行 Cargo 原生测试，并对单文件或 Cargo 二进制执行 stdin/stdout JSON 测试
- 五级教学提示，以及在同一会话中升级提示和重新诊断
- OpenAI Chat Completions 兼容模型接入、命名 profile 和配置向导
- 模型辅助的提示增强、失败测试知识点映射和边界测试生成
- Markdown 报告、完整会话轨迹、查看/非重执行回放、自动续聊记录和手动导出
- 单次、会话和历史累计 Token/成本统计，以及会话/周期 Token 预算
- `auto/low/medium/high/xhigh/max` 六档诊断策略、源码范围控制和高档位二次验证
- 分阶段进度、逐步确认，以及编译、测试和模型调用的终端协作式取消
- 学习画像、反馈记录、遗忘衰减和薄弱点展示；该能力属于提前落地的 V2 实验功能

当前边界：

- medium 及更高 effort 会运行 Cargo 原生测试；外部 JSON 测试只适用于可执行 bin，多 bin 项目需要 `--bin`，纯库项目没有可运行的 stdin/stdout 目标。low 按其策略跳过测试。
- 外部 JSON 测试按“退出码为 0，且 stdout 去除首尾空白后与 `expected_output` 相同”判定。
- 交互终端可用 `q` / `cancel` / `exit` 停止编译、Cargo、学生程序或模型任务；编译类子进程默认限时 120 秒，每个外部用例默认限时 10 秒，均可由 CLI 调整。
- `context_length` 以 UTF-8 字节数作为跨 tokenizer 的保守上界控制请求；实际 Token 与费用仍只读取 API 返回的 `usage`。
- 生成测试依赖模型对题意和期望输出的理解；生成结果会经过 JSON 结构校验，但仍应由用户审阅。

## 设计原则

1. **确定性逻辑优先。** 编译、运行、测试判定、rustc 解析、状态变化、知识点枚举约束、掌握度和成本计算均由 Rust 完成。
2. **教学优先。** 默认从最少的信息开始，用户主动请求后才逐级展开；只有 Level 5 提供参考方案。
3. **证据优先。** 报告保留错误位置、错误码、失败用例、期望输出和实际输出，不让模型代替编译器或测试做事实判断。
4. **模型可选。** 未配置模型时，编译诊断、测试执行、基础分类和基础提示仍可使用。

## 环境要求

- 可构建本项目的稳定版 Rust 工具链
- `cargo` 和 `rustc` 可从 `PATH` 访问
- 使用云端模型时需要相应服务的 API Key 和网络连接
- 使用 Ollama 等本地模型时，需要先启动兼容 OpenAI Chat Completions 的本地服务

```bash
rustc --version
cargo --version
```

## 安装

在仓库根目录构建发布版本：

```bash
cargo build --release
./target/release/pada --help
```

也可以从当前源码目录安装到 Cargo 的二进制目录：

```bash
cargo install --path . --force
pada --help
```

开发期间可直接运行：

```bash
cargo run -- diagnose --problem problem.md --code main.rs
```

下文统一使用 `pada`。如果没有安装，请将它替换为 `cargo run --`。

## 快速开始

准备题目描述 `problem.md` 和学生代码 `main.rs`：

```bash
pada diagnose --problem problem.md --code main.rs
```

PADA 会编译代码并输出 Level 1 诊断。真实终端中默认继续进入导师模式：

```text
pada[1]> next
pada[2]> hint 3
pada[3]> recheck
```

推荐的学习流程是：阅读当前提示、自己修改源文件、运行 `recheck`，再根据新证据决定是否请求更高等级提示。

诊断深度默认是 `medium`，也可显式选择：

```bash
pada diagnose --problem problem.md --code main.rs --effort high
```

| 模式 | 行为摘要 |
|---|---|
| `auto` | 根据错误数、文件数、测试失败、运行时错误和源码规模自动选择 |
| `low` | 最小上下文、跳过测试，不做二次验证 |
| `medium` | 常规上下文、运行测试，默认模式 |
| `high` | 更多相关源码、运行测试并验证 1 次 |
| `xhigh` | 大范围跨文件上下文、验证 1 次 |
| `max` | 最完整上下文、验证 2 次 |

模型推理强度只控制单次调用的推理参数，不限制调用次数。诊断会按实际问题数调用模型；只有配置的 Token/成本预算可以阻止后续调用。交互终端中，一轮包含多条模型增强诊断时会逐条分页显示；Unix 终端无需回车即可使用 `n`、`p`、`q`，页首和页尾显示 `x/y`。Enter 也可前进，但在最后一页不会退出，只有 `q` 结束浏览。

下面以Deepseek说明本Agent对思考模式的管理：

官方 DeepSeek 接口在 `reasoning = false` 时显式关闭思考；开启时，知识点映射和三级提示始终使用 `low`，其余任务（包括生成测试及四五级提示）在 `low/medium` 下使用 `low`，`high/xhigh` 下使用 `high`，`max` 下使用原生 `max`。默认 `medium` 因而可以降低推理耗时并继续运行测试，无需切换到跳过测试的 `low`。

Reasoning 在新配置及省略字段时默认关闭；已有显式 `reasoning = true` 的配置继续生效。

`reasoning_protocol` 控制不同接口的参数适配，默认 `auto` 按 DeepSeek 官方主机或 Ollama 默认端口识别；代理、非标准端口和其他服务可手动指定。不会仅因模型同名而猜测协议。

脚本或 CI 中可执行一次后退出：

```bash
pada diagnose \
  --problem problem.md \
  --code main.rs \
  --no-interactive
```

## 输入格式

### 题目

`--problem` 接收 UTF-8 文本文件，通常使用 Markdown。文件名（不含扩展名）会作为会话标题，全文会作为题目描述供报告和模型任务使用。

### 单文件提交

`--code` 指向一个 Rust 源文件。PADA 使用 Rust 2021 edition 调用 `rustc`；编译成功后生成临时可执行文件，必要时运行外部测试，诊断结束后删除临时文件。

```bash
pada diagnose --problem problem.md --code student.rs
```

### 多文件项目提交

`--project` 指向含 `Cargo.toml` 的项目根目录。PADA 会执行 `cargo check`，并在允许测试的 effort 下运行项目自身的 `cargo test`：

```bash
pada diagnose --problem problem.md --project ./student_project
```

`--code` 与 `--project` 必须且只能提供一个。带 `--tests` 或 `--generate-tests` 时，PADA 通过 Cargo JSON 构建消息定位 bin，并在项目目录中运行 stdin/stdout 用例。多 bin 项目需要显式选择：

```bash
pada diagnose \
  --problem problem.md \
  --project ./student_project \
  --bin solution \
  --tests tests.json
```

纯库项目仍可执行原生测试，但没有可运行外部用例的 bin。

### JSON 测试

`--tests`（别名 `--test`）接收 JSON 数组，每项必须包含 `name`、`input` 和 `expected_output`：

```json
[
  {
    "name": "empty_input",
    "input": "",
    "expected_output": "0"
  },
  {
    "name": "normal_case",
    "input": "1 2 3\n",
    "expected_output": "6"
  }
]
```

运行单文件测试：

```bash
pada diagnose \
  --problem problem.md \
  --code main.rs \
  --tests tests.json
```

每个用例的 `input` 会写入程序标准输入。只有程序正常退出且实际标准输出与期望输出在去除首尾空白后完全相等，才算通过。当前报告不会把 stderr 作为实际输出展示，也不支持浮点误差或自定义比较器。

进入导师模式后，可以替换当前测试集并立即重新诊断：

```text
pada[2]> test tests.json
```

## 五级提示

| 等级 | 内容 | 默认生成方式 |
|---|---|---|
| 1 | 错误类别 | Rust 确定性生成 |
| 2 | 错误位置 | Rust 确定性生成 |
| 3 | 相关知识点 | Rust 映射；配置模型后可补充教学解释 |
| 4 | 修改方向 | Rust 基础方向；配置模型后可增强 |
| 5 | 参考方案 | 配置模型时生成结构化参考方案，否则使用基础提示 |

启动时可设置初始等级：

```bash
pada diagnose --problem problem.md --code main.rs --hint 3
```

Level 3 使用与本题不同的通用示例讲解知识点。编译错误的 Level 4 必须引用 Rust 确定的 `P0`/`S0` 诊断位置，结构校验通过后才展示；不允许把无诊断证据的其他函数当作修改目标。Level 5 才允许提供与错误相关的最小参考片段。

## 导师模式命令

命令前的反斜杠可以省略，例如 `next` 与 `\next` 等价。

| 命令 | 作用 |
|---|---|
| `next` | 进入下一级提示并重新显示报告 |
| `hint [1-5]` | 查看当前等级，或直接切换到指定等级 |
| `effort [auto/low/medium/high/xhigh/max]` | 查看或切换当前会话思考模式；不重复输出当前报告，在下一次诊断时生效 |
| `recheck` | 重新读取已修改的提交并开始下一轮诊断 |
| `show` | 再次显示当前等级的报告 |
| `test <文件.json>` / `tests <文件.json>` | 替换测试集并重新诊断 |
| `case` | 调用当前模型生成测试 JSON 文件 |
| `progress` / `process` | 查看学习画像、掌握度和薄弱点 |
| `understood` / `懂了` | 为当前诊断涉及的知识点记录“已经理解” |
| `notyet` / `还不会` | 为当前诊断涉及的知识点记录“还没理解” |
| `usage` | 查看当前会话的 Token 与成本统计 |
| `config` | 启动模型配置向导；可新增、更新、切换或删除 profile，并立即应用结果 |
| `save <文件名>` | 手动导出当前会话 JSON |
| `help` / `?` | 显示命令帮助 |
| `exit` / `quit` | 保存当前状态并退出 |

## 常用工作流

### 逐阶段确认

```bash
pada diagnose --problem problem.md --code main.rs --step
```

逐步模式会在编译、分析/测试和报告生成前说明即将执行的操作：

- `Enter` 或 `c`：执行当前阶段
- `a`：连续执行本轮剩余阶段
- `h`：查看说明
- `q`：在阶段开始前安全取消

执行 `recheck` 后会重新启用逐步确认。非交互环境传入 `--step` 时会提示并按连续模式运行。逐步模式不会同时绘制动态进度条。

### 导出 Markdown 报告

```bash
pada diagnose \
  --problem problem.md \
  --code main.rs \
  --report result.md
```

`--report` 只取所给路径的文件名，并将报告写入统一数据目录的 `reports/`，不会写到参数中指定的其他父目录。

### 保存、加载与继续会话

手动导出会话：

```bash
pada diagnose \
  --problem problem.md \
  --code main.rs \
  --save rust-session.json
```

会话文件包含题目原文、恢复上下文、已记录的工具调用及输出摘要、Agent 决策、模型交互和用量记录。导师模式遇到同名导出文件会询问覆盖或更换名称；非交互模式拒绝静默覆盖。

每个导师会话还会自动保存，最多保留最近 20 条。列出并继续记录：

```bash
pada resume
pada resume 1
pada resume session_123456789
```

`resume` 使用自动会话记录恢复原题目、提交、外部测试文件、profile 覆盖项、预算、effort 和学习画像路径，并重新执行诊断。为避免恢复时隐式调用模型，它固定从 Hint 1 开始，也不会重放历史中自动生成的测试。旧版会话如果没有恢复上下文，只能配合当前输入用 `--history` 加载记录并重新诊断：

```bash
pada diagnose \
  --problem problem.md \
  --code main.rs \
  --history exported-session.json
```

查看步骤轨迹或直接回放已保存的报告：

```bash
pada history
pada history 1
pada history 1 --full
pada replay 1
```

`history` 接受列表序号、会话 ID 或 JSON 路径；`replay` 只读取报告快照，不重新编译、运行测试或调用模型。

### 使用模型生成边界测试

启动时直接生成并运行附加测试：

```bash
pada diagnose \
  --problem problem.md \
  --code main.rs \
  --profile local \
  --generate-tests \
  --budget 20000
```

`--generate-tests` 生成的用例会加入本次内存中的测试集。导师模式中的 `case` 会要求模型生成 5–8 个用例，并将成功解析出的用例保存到题目文件所在目录：

```text
pada[2]> case
已生成 6 个测试用例并保存到: .../generated_tests.json
pada[2]> test .../generated_tests.json
```

文件名从 `generated_tests.json` 开始；存在同名文件时使用 `generated_tests_2.json` 等名称，不覆盖已有文件。

## 模型配置

模型不是基础诊断的必需项。需要模型增强、测试失败知识点映射或自动测试生成时，可在导师模式输入 `config`，也可手工创建数据目录下的 `config.toml`：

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

[profiles.cloud]
endpoint = "https://api.example.com/v1/chat/completions"
api_key = "your-api-key"
model_name = "your-model"
context_length = 64000
reasoning = false
input_price = 1.0
output_price = 2.0
```

字段说明：

| 字段 | 说明 |
|---|---|
| `active_profile` | 未传 `--profile` 时使用的 profile |
| `endpoint` | OpenAI 兼容服务根地址、`/v1` 地址或完整 Chat Completions 地址 |
| `api_key` | Bearer API Key；本地服务可留空 |
| `model_name` | 请求体中的模型名称 |
| `context_length` | 模型上下文窗口；请求前会为输出和协议预留空间，并按保守上界裁剪长消息 |
| `reasoning` | 是否请求开启思考，默认 `false`；实际支持取决于服务与模型 |
| `reasoning_protocol` | 默认 `auto`；可选 `deepseek`、`ollama`、`enable_thinking`、`compatible` |
| `output_limits` | 按任务配置输出 Token 上限，省略时使用下方默认值 |
| `input_price` | 每百万输入 Token 的价格 |
| `output_price` | 每百万输出 Token 的价格 |

服务根地址会自动补全为 `/v1/chat/completions`，以 `/v1` 结尾的地址会补全 `/chat/completions`。已有完整地址会原样使用。

| 思考协议 | `reasoning = false` | `reasoning = true` |
|---|---|---|
| `deepseek` | `thinking.type = disabled` | `thinking.type = enabled`，按任务适配强度 |
| `ollama` | `reasoning_effort = none` | 使用 low/medium/high；知识点映射和三级提示使用 low |
| `enable_thinking` | `enable_thinking = false` | `enable_thinking = true` |
| `compatible` | 省略参数，不能保证服务端关闭思考 | 保留旧版 reasoning / reasoning_effort 扩展 |

Ollama 的 [兼容接口](https://docs.ollama.com/api/openai-compatibility) 支持上述参数，需使用支持此协议的服务版本。GPT-OSS 无法完全关闭思考，因此关闭设置会改用 low 并显示提醒。[模型限制](https://docs.ollama.com/capabilities/thinking)

百炼等支持 `enable_thinking` 的混合思考模型可在 profile 中设置 `reasoning_protocol = "enable_thinking"`。纯思考模型无法借此关闭推理，应选择支持切换的模型。[百炼思考模式说明](https://www.alibabacloud.com/help/en/model-studio/deep-thinking)

自定义接口的配置向导提供协议选择；DeepSeek/Ollama 预设会保存对应协议，支持代理或非默认端口。未知接口使用 compatible 行为并显示提醒，不宣称已关闭服务端推理。

每次调用都会设置输出上限。可在对应 profile 下按任务覆盖，例如：

```toml
[profiles.local.output_limits]
mapping = 2048
concept = 2048
direction = 3072
solution = 4096
test_generation = 8192
```

上面是默认值；批量提示会按单项上限乘本批用例数量（最多 8）。输出上限超过 `context_length` 的可用空间时会自动收窄，长输入会保留首尾并带“上下文已裁剪”标记。推理模型可能把思考过程计入输出上限，复杂任务若提示“达到长度上限”，可提高对应值。被截断的结果不会作为完整提示缓存，也不会写成测试文件；已发生的 API 用量仍被记录。

为减少等待，同一组知识点的三级讲解会复用；多个四五级失败用例的提示每批最多处理 8 项，并逐项校验编号。题目、源码和失败结果未变化时，知识点映射可命中缓存。每条错误的位置和测试证据仍保留在报告中。缓存仅在当前服务实例内有效，切换 profile 或 effort 后重建。

调用统计现在区分首个响应事件、首个推理块和首段可见正文，并展示 API 提供的推理 Token（属于输出 Token，不重复计费）。服务返回完整 JSON 时会明确标记，不能据此单独推算推理时间。失败与取消也会保存等待时长；未取得完整 API 响应时，用量显示未知。

API Key 以明文保存在 TOML 中，请限制配置文件权限，不要提交到版本控制。价格单位由用户自行统一，例如全部填写人民币或美元；PADA 只按同一单位计算数值，不做货币转换。

选择指定 profile：

```bash
pada diagnose \
  --problem problem.md \
  --code main.rs \
  --profile cloud
```

如果不存在配置文件，PADA 不调用模型；显式指定不存在的 profile 会报错。模型响应中的 `usage.prompt_tokens` 和 `usage.completion_tokens` 用于统计 Token，PADA 不在本地估算缺失用量；成功响应没有相应字段时当前记录为 0。

导师模式输入 `config` 可删除已有 profile，删除前需要确认。删除当前 profile 后会自动启用按名称排序的下一个可用 profile；删除最后一个 profile 后模型能力停用。删除完成后直接返回导师提示符，不会重新输出当前报告；后续 `show`、`hint` 或 `recheck` 使用更新后的配置。

## Token、成本与任务取消

`--budget <数量>` 设置当前会话总 Token 上限；`--period-budget <数量>` 以数据目录中持久化的历史累计用量限制跨会话调用。每次模型调用前，PADA 都会检查相应预算：

```bash
pada diagnose --problem problem.md --code main.rs --budget 10000
pada diagnose --problem problem.md --code main.rs --period-budget 100000
```

预算不是单次请求的预留上限，因此最后一次已开始的调用可能使累计值超过预算。启动生成、诊断轮次和导师命令完成后，用量会增量写入 `usage/history.json`；新进程会在联网前加载并检查周期预算。导师模式输入 `usage` 可查看当前会话、历史累计和按配置价格计算的成本。

在真实终端中执行诊断时，可输入 `q`、`cancel` 或 `exit` 并回车停止当前编译、`cargo check`、学生程序或模型任务。取消子进程时 PADA 会终止并回收进程；Unix 上也会终止同一进程组中的后代。取消模型任务时会丢弃未完成正文并保存失败轨迹；启动参数 `--generate-tests` 也使用同一取消入口。取消只表示客户端停止等待，服务端是否立即停止生成以及是否计费取决于模型服务。

`--compile-timeout` 控制每次 rustc/Cargo 子进程，默认 120 秒；`--run-timeout` 控制每个外部测试用例，默认 10 秒。外部测试逐项显示进度，Cargo 原生测试完成后显示通过数。

## 学习画像

学习画像默认保存在数据目录的 `learning/profile.json`。它根据诊断结果和 `understood` / `notyet` 反馈更新知识点掌握度，并以 30 天时间常数应用遗忘衰减。相同提交产生的同类自动诊断通过稳定证据键去重，避免仅重新打开会话就重复扣分。

```text
pada[2]> progress
```

如需隔离画像，可传入自定义文件：

```bash
pada diagnose \
  --problem problem.md \
  --code main.rs \
  --memory ./profiles/learner-a.json
```

画像摘要会注入模型任务，用于优先解释薄弱点。掌握度、置信度、衰减与薄弱点排序都由 Rust 计算。该功能属于实验能力，模型分值不应被视为正式学习评价。

## 数据目录

数据根目录按以下优先级确定：

1. 全局参数 `--data-dir <目录>`
2. 环境变量 `PADA_HOME`
3. `$HOME/.pada`
4. 无法取得 HOME 时使用当前目录 `.pada`

```bash
pada --data-dir ./pada-data diagnose --problem problem.md --code main.rs
PADA_HOME=./pada-data pada resume
```

目录布局：

```text
~/.pada/
├── config.toml
├── learning/
│   └── profile.json
├── reports/
├── usage/
│   └── history.json
├── sessions/
│   ├── auto/       # 自动续聊记录，最多 20 条
│   └── exported/   # save / --save 手动导出
```

`--report` 和 `--save` 只使用传入路径的文件名，分别落到 `reports/` 和 `sessions/exported/`。

## 输出与颜色

真实终端中，错误类别、知识点、提示和成功状态使用语义颜色。stdout 不是终端或设置 `NO_COLOR` 时自动输出纯文本：

```bash
NO_COLOR=1 pada diagnose --problem problem.md --code main.rs
```

模型调用显示独立的开始、完成、失败或取消状态；基础诊断显示编译、分析/测试和报告三个阶段的进度。

## CLI 参数

顶层命令：

```text
pada [--data-dir <目录>] diagnose [选项]
pada [--data-dir <目录>] resume [会话序号或 ID] [--no-interactive] [--effort <模式>]
pada [--data-dir <目录>] history [会话序号、ID 或 JSON 路径] [--full]
pada [--data-dir <目录>] replay <会话序号、ID 或 JSON 路径>
```

`diagnose` 参数：

| 参数 | 必需 | 说明 |
|---|---:|---|
| `--problem <文件>` | 是 | 题目描述 |
| `--code <文件>` | 二选一 | Rust 单文件提交 |
| `--project <目录>` | 二选一 | 含 `Cargo.toml` 的 Cargo 项目 |
| `--bin <名称>` | 否 | Cargo 外部测试使用的二进制目标 |
| `--compile-timeout <秒>` | 否 | 单个 rustc/Cargo 子进程时限，默认 120 |
| `--run-timeout <秒>` | 否 | 单个 stdin/stdout 用例时限，默认 10 |
| `--tests <文件>` / `--test <文件>` | 否 | stdin/stdout JSON 测试 |
| `--generate-tests` | 否 | 调用模型生成测试并加入本次测试集 |
| `--hint <1-5>` | 否 | 初始提示等级，默认 1 |
| `--profile <名称>` | 否 | 覆盖配置中的活动 profile |
| `--budget <数量>` | 否 | 当前会话 Token 预算 |
| `--period-budget <数量>` | 否 | 数据目录内跨会话累计 Token 预算 |
| `--effort <模式>` | 否 | auto/low/medium/high/xhigh/max，默认 medium |
| `--report <文件名>` | 否 | 导出 Markdown 报告 |
| `--history <文件>` | 否 | 加载已有会话 JSON |
| `--save <文件名>` | 否 | 手动导出会话 JSON |
| `--memory <文件>` | 否 | 使用独立学习画像 |
| `--step` | 否 | 逐阶段确认 |
| `--no-interactive` | 否 | 单次诊断后退出 |

以当前二进制输出为准查看帮助：

```bash
pada --help
pada diagnose --help
pada resume --help
```

## 诊断机制

PADA 的确定性诊断链路如下：

1. 读取题目、提交和可选测试。
2. 单文件调用 `rustc`；Cargo 项目调用 `cargo check`，需要外部测试时构建并解析 bin。
3. 编译失败时解析诊断头、错误码、主位置和 note/help。
4. 将常见错误码映射到类型系统、名称与模块、Trait、模式匹配、泛型、生命周期、借用、所有权、语法等内置知识点。
5. Cargo 项目运行原生测试；存在 JSON 用例时，运行单文件或 Cargo 二进制并比较输出。
6. 当前提示为 Level 3–5 且配置模型后，对失败测试进行批量语义映射，并把输出限制在内置知识点枚举内；Level 1–2 不为此调用模型。
7. 按当前等级生成提示，更新会话轨迹和学习画像，输出报告。

顶层错误分类只包含“编译错误”和“逻辑错误”：panic、异常退出、边界条件和算法实现问题都归入逻辑错误，并通过运行证据与知识点继续细分。无法确定的知识点会保持为空或回退为基础逻辑错误分类，而不是让模型创造新的分类值。

## 故障排查

- **提示找不到 `rustc` / `cargo`**：确认 Rust 工具链已安装且命令位于 `PATH`。
- **Cargo 项目提示找不到文件**：`--project` 必须指向包含 `Cargo.toml` 的目录。
- **测试 JSON 解析失败**：确认顶层是数组，且每项三个字段都是字符串。
- **模型 profile 不存在**：检查数据目录中的 `config.toml` 和 `active_profile`，或在导师模式运行 `config`。
- **模型接口返回 404**：检查 endpoint；通常可以填写服务根地址，PADA 会补全标准路径。
- **模型响应无法解析**：自动测试要求 JSON 数组，测试知识点映射要求受限 JSON；服务若额外输出说明文字可能导致失败。
- **`resume` 没有记录**：确认使用了同一个 `--data-dir` 或 `PADA_HOME`，且此前启动过导师会话。
- **输出包含 ANSI 颜色码**：设置 `NO_COLOR=1`。

## 开发

核心业务使用 Rust 实现，`src/main.rs` 负责 CLI 参数、流程编排和输出，领域逻辑位于库模块：

```text
src/
├── agent/       # 交互、模型任务、提示增强、导出与进度
├── analysis/    # rustc 解析、分类、知识点映射和基础提示
├── config/      # 模型 profile 与配置向导
├── history/     # 会话、轨迹和序列化
├── memory/      # 学习画像、衰减与反馈
├── telemetry/   # Token、成本与预算
├── tools/       # 编译、运行和测试生成
├── models.rs    # 核心领域类型
├── report.rs    # 文本、彩色文本和 Markdown 报告
├── storage.rs   # 数据目录与文件生命周期
└── main.rs      # CLI 入口和工作流编排
```

运行完整测试：

```bash
cargo test --all-targets
```

提交前建议同时运行：

```bash
cargo fmt --check
cargo clippy --all-targets --all-features
```

测试覆盖编译器调用、rustc 解析、分类映射、提示等级、Runner、报告、配置、会话历史、存储、模型任务、Token/预算、交互命令和学习画像。真实 Rust 样例位于 `tests/fixtures/rust/`。

架构与实现约束参见 [DESIGN.md](DESIGN.md)，开发约定参见 [AGENTS.md](AGENTS.md)。

## 后续重点

DESIGN.md §12 的六项 V1 收敛工作已按顺序落地。后续优先稳定现有 Rust CLI：根据真实作业样例继续补充诊断规则，验证不同平台的子进程回收与 Cargo 布局，并保持模型兼容接口和历史格式的回归覆盖。在此基础稳定前，不扩展 Web UI、IDE 插件或其他语言。
