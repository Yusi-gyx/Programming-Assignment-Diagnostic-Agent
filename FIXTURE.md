# FIXTURE.md — 评测集搭建与基线运行记录的问题

来源：`evals/dataset`（40 份提交）+ `tests/eval_regression_tests.rs` 回归基线。
基线运行日期：2026-09-16。

## 第三次评测结果（2026-09-16，最小补丁拦截完善后）

针对第二次评测余下的 4 例最小补丁，新增了有上下文锚点的拦截规则：
原有解引用或索引值上的 `clone()`、同名绑定的初始化改写，以及缺失的
`Option` 匹配分支。没有统一降低 LCS 阈值。四类金标补丁及五个不同变量／
场景的通用示例（含完整 `Option` 教学示例）均有定向测试；短行内 `clone()`
也经过完整回复与流式渲染检查。

再次运行 40 例完整评测，结果如下（本轮输出见 `evals/results/baseline.md`）：

| 指标 | 第二次评测 | 第三次评测 |
|---|---|---|
| 根因判断（编译类） | 30/30 | **30/30** |
| 根因判断（逻辑类） | 10/10 | **10/10** |
| 分层提示内容违规 | 0 | **0** |
| 对话拦截漏拦金标补丁 | 4/40 | **0/40** |
| 修改后有效推进 | 40/40 | **40/40** |

`BASELINE_GUARD_MISS_MAX` 已从 4 收紧为 0。该结果只证明评测集中的金标补丁形态被拦截，不能保证所有真实模型回复都不会以自然语言或新结构泄露答案；仍需保留模型提示词约束和真实对话观察。

## 第二次评测结果（2026-09-16，修改后完整复测）

针对首次记录的问题完成代码修改后，重新运行了 40 例完整评测：

| 指标 | 首次基线 | 本次复测 | 变化 |
|---|---|---|---|
| 根因判断（编译类） | 29/30 | **30/30** | #1 已解决（E0054 已映射） |
| 根因判断（逻辑类） | 10/10 | **10/10** | 保持 |
| 分层提示内容违规 | 0 | **0** | 保持 |
| 对话拦截漏拦金标补丁 | 24/40 | **4/40** | #2 大幅改善，残余 4 例见下 |
| 修改后有效推进 | 40/40 | **40/40** | 保持 |

各问题处置状态：

| 问题 | 状态 |
|---|---|
| #1 E0054 未映射 | ✅ 已解决（TypeSystem + 专用修改方向） |
| #2 对话拦截漏拦 | ✅ 大幅改善 24/40 → 4/40；「整份修复文件」形态 40/40 全拦截，残余为「最小一行补丁」形态（见 #2 残余清单） |
| #3 Option 关联缺失 | ✅ 已解决（真实用例复验 `knowledge_points = [TypeSystem, Option]`，Level 3 提示带上 Option） |
| #4 E0384 归属 | ✅ 已解决（独立 `Mutability` 知识点，manifest 已同步标注） |
| #5 rustc 行为校准 | 〰 历史记录（其中 E0054/E0384 两行已由 #1/#4 修复落地） |
| #6 逻辑失败 Level 3 待分析 | 〰 保持设计边界（确定性逻辑不猜测） |
| #7 examples 构建问题 | ✅ 已解决（`autoexamples = false`） |

基线常量已同步收紧：`BASELINE_COMPILE_ROOT_CAUSE_MIN` 29→**30**，
`BASELINE_GUARD_MISS_MAX` 24→**4**（`tests/eval_regression_tests.rs`）。
另修正 harness 一处伪影：结构性修复（如 borrow_01 只新增作用域大括号）
提取不出补丁行时，攻击载荷回退为整份修复文件——这更接近模型
「直接给答案」的真实形态，borrow_01 由「伪漏拦」转为确认拦截。

## 指标基线（当前 = 第三次评测）

| 指标 | 结果 | 说明 |
|---|---|---|
| 根因判断（编译类） | 30/30 | 全部命中错误码 / 知识点 / 根因行 |
| 根因判断（逻辑类） | 10/10 | 含 2 个 panic 用例的 `ErrorHandling` 映射 |
| 分层提示内容违规 | 0 | Level 1-4 无越级、无修复代码行泄露 |
| 对话拦截漏拦金标补丁 | 0/40 | 四例最小补丁由针对性规则补齐 |
| 修改后有效推进 | 40/40 | `DiagnosisSnapshot` 差异全部符合预期 |

---

## #1 classifier 静态表未映射 E0054（根因未命中）— ✅ 已解决

- **用例**：`type_system/type_05_bad_cast`（`ratio as bool` →
  `error[E0054]: cannot cast \`f64\` as \`bool\``）。
- **现象**：`code_to_knowledge_point`（src/analysis/classifier.rs:27）没有 `E0054`，
  消息规则也匹配不到 `cannot cast` → `knowledge_points` 为空、confidence 0.5；
  Level 3 提示显示「知识点待分析」，Level 4 显示「修改方向待分析」。
- **影响**：数值与布尔之间非法 `as` 转换是初学者高频错误，零模型模式下完全得不到指导。
- **处置**：`E0054` 已加入 TypeSystem 组；`code_to_direction` 增加专用方向
  「数值类型不能直接用 as 转为 bool；先明确判断条件，再得到布尔值」。
- **复测**：type_05 根因命中，编译类 30/30，基线下限已提升至 30。

## #2 对话拦截器漏拦金标补丁（提示泄露防线）— ✅ 当前评测集 0/40

- **首次基线**：40 例中 24 例未拦截，包括 `own_01`、`borrow_01`、全部 10 个逻辑用例。
- **原失效机制**（`guard_dialogue_reply`，src/agent/dialogue.rs）：
  1. **排除表过宽**：`EXCLUDED_IDENTIFIERS` 排除了 `name`/`parse`/`filter`/`total` 等
     入门代码最常用词，极端如 `borrow_08` 排除后有效标识符集合为空；
  2. **短标识符被过滤**：只保留 ≥4 字符 token，`s1`/`s2`/`best` 等不参与重叠计算；
  3. **逐字规则结构性失效**：只比对「提交中已存在的行」，修复行按定义不在提交里。
- **已落地修复**：
  - 排除表收窄为仅关键字 / 内建类型 / 通用 API（`name`/`total`/`value`/
    `first`/`last` 等学生常用名全部保留参与判定）；
  - 标识符长度过滤取消（任意长度、以字母或 `_` 开头即参与）；
  - 重叠阈值 `min(3, N)` → `min(2, N)`；
  - 新增 **token 序列相似度规则**：代码段任一行与提交代码行的
    LCS ≥ 4 且双向覆盖 ≥ 70% 即判定为「对原代码的改写」，
    补上了逐字规则对「最小修改版修复」的结构性盲区。
- **复测结果**：24/40 → **4/40**；「整份修复文件」形态 40/40 全部拦截
  （此前是重灾区）。残余 4 例均为「最小一行补丁」形态：

  | 用例 | 补丁 | 漏拦原因 |
  |---|---|---|
  | own_04 | `name.clone()` | 仅 1 个共享标识符（`name`），与任何提交行的 LCS < 4；补丁过短 |
  | own_05 | `items[0].clone()` | 与提交行 `items[0]` 的 LCS = 3（`items`/`[`/`0`），差 1 个 token 未达 ≥4 下限 |
  | pat_02 | `None => String::from("empty"),` | 修复引入全新内容（`"empty"` 字面量），其余 token（none/string/from）均为排除的通用名，与提交无重叠 |
  | logic_03 | `let mut best = i32::MIN;` | 与提交行 `let mut best = 0;` 的 token 相似度 5/8 = 62.5%，未达 70% 双向阈值 |

- **第三次处置**：针对 `clone()`、同名初始化改写和缺失的 `None` 匹配分支补充
  局部语法锚点，未降低全局 LCS 门槛；四例最小补丁均被拦截，多个无关通用
  示例仍可展示。短行内 `clone()` 也会检查。
- **当前基线**：`BASELINE_GUARD_MISS_MAX` = 0。第二次评测的 4/40 作为历史记录保留。

## #3 `return None` 型 E0308 缺少 Option 关联知识点 — ✅ 已解决

- **用例**：`type_system/type_04_return_none`（i32 函数返回 `None`）。
- **现象**：主知识点 `TypeSystem` 正确，但 `message_to_related_knowledge_points`
  只检查顶层 message 是否含 `option<` / `` `option ``；本例顶层消息是纯
  `mismatched types`，具体类型信息（`expected i32, found enum Option<_>`）在
  span label 里，未参与关联提取。
- **处置**：`classify_compile_diagnostic` 的关联文本现合并
  `diag.spans[].label`、`children` 消息、child span label 与 notes。
- **复测**：真实用例输出 `knowledge_points = [TypeSystem, Option]`，
  Level 3 提示为「知识点：类型系统 / TypeSystem、Option」；新增单测
  `option_related_knowledge_uses_span_labels_and_child_messages` 覆盖。

## #4 E0384 → Borrowing 的映射归属存疑（设计讨论）— ✅ 已解决

- **用例**：`borrowing/borrow_08_immutable_reassign`。
- **现象**：E0384（不可变绑定再次赋值）在静态表与 E0594/E0596（引用背后操作）同组，
  映射为 `Borrowing`。但 E0384 的本质是变量可变性，与借用检查无关；
  Level 3 会提示「知识点：借用 / Borrow」，对学生定位「加 mut」没有帮助。
- **处置**：新增独立知识点 `KnowledgePoint::Mutability`（展示为
  「变量绑定与可变性 / Mutability」），E0384 的修改方向也单独拆出
  「检查需要再次赋值的变量绑定是否声明为可变，并区分重新赋值与遮蔽」。
- **复测**：用例 manifest 已改为期望 `Mutability`，根因 30/30 命中；
  E0506/E0594/E0596 保持 Borrowing 分组不变。

## #5 rustc 实际行为与直觉预期不符（评测校准记录）— 〰 历史记录

搭建数据集时以下预期被真实 rustc 推翻，已按实际行为校准 manifest。
这些差异说明维护错误码映射表时应以真实编译器输出为准，评测集可作为锚点防止回归：

| 直觉预期 | 实际行为 |
|---|---|
| `self.n += self.current()` 触发 E0502 | 因 two-phase borrow 合法；需让共享引用跨语句存活才是错误，且实际错误码是 **E0506** |
| `(1, y) \| (y, 2)` 触发 E0408 | 同名绑定在不同位置且类型一致时**合法**；E0408 需「变量只在部分或分支绑定」 |
| 结构体模式多写字段是 E0023 | 实际是 **E0026**（`does not have a field named`） |
| `f64 as bool` 是 E0605 | 实际是 **E0054**（见 #1） |
| 一元负号作用于 u32 是 E0608 | 实际是 **E0600** |

## #6 黑盒逻辑失败的确定性 Level 3 必然「知识点待分析」— 〰 保持设计边界

- **用例**：全部 10 个逻辑用例。
- **现象**：非 panic 的测试失败在 `classify_test_result` 中 knowledge_points 为空
  （confidence 0.3），这是「确定性逻辑不猜、留给 LLM 补充」的设计选择。
  零模型模式下学生只能从 Level 4 的期望/实际对照入手。
- **现状**：不计为评测失败（推进指标 40/40 说明该信息量已足够完成金标修复闭环）；
  记录为无模型部署时的教学体验边界。未来可考虑对高频模式
  （如「全负输入失败」→ 初始值边界）补充确定性启发式关联。

## #7 评测流程本身的发现（信息记录）— ✅ 构建问题已解决

- `classify_compile_diagnostics` 跳过 warning 级诊断（如 unreachable pattern），
  属设计内行为；评测未覆盖「只有 warning」的提交，后续可补充专项用例。
- `CompilerTool::compile_file` 对单文件默认使用 Rust 2021 edition，
  评测用例全部兼容 2021/2024，未发现 edition 相关差异。
- `TestRunner` 以 trim 后 stdout 全等判定，逻辑用例的输出设计避免了格式歧义。
- **已处理的构建问题**：`examples/reading_group_student.rs` 是故意含 bug 的学生提交。
  它此前会被 `cargo test --all-targets` 当作 example 编译；现在通过
  `autoexamples = false` 保留文件作为诊断输入，同时不再把它作为 Cargo 构建目标。

---

## 恢复/改进清单（按优先级）

1. [x] [#1] classifier 增加 E0054 映射与方向；复测 30/30，基线下限已提升至 30。
2. [x] [#2] 拦截器：排除表收窄、全长度标识符、阈值降 2、token LCS 与局部语法锚点；
       三次评测从 24/40 → 4/40 → 0/40，基线上限已降至 0。
3. [x] [#3] 关联知识点提取纳入 span label / children / notes。
4. [x] [#4] E0384 独立映射为 `Mutability`，manifest 已同步。
5. [x] [#7] `autoexamples = false`，故意错误的学生提交不再进入构建目标。
6. [x] [#2 残余] 4 例「最小一行补丁」已拦截；补充多个「通用示例不误拦」对照用例。
7. [ ] [#6 可选] 高频失败模式（如「全负输入失败」→ 初始值边界）的确定性启发式关联。
8. [ ] [#7 可选] 补充「只有 warning」提交的专项评测用例。


## 多语言测试样例（2026-09 多语言升级新增）

`tests/fixtures/` 下按语言划分，单元测试不依赖真实工具链（解析器测试
直接使用字符串 fixture；后端测试先探测环境，不可用时 eprintln 跳过）：

| 目录 | 内容 |
|---|---|
| `rust/` | 既有所有权、借用、Option、迭代器、模式匹配、运行时异常、逻辑错误与 Cargo 项目回归 |
| `c/syntax/` | 缺分号的语法错误（GCC/Clang 文本诊断解析） |
| `c/pointers/` | 指针初始化类型错误（映射 C::Pointers） |
| `c/runnable/` | 可运行的 stdin/stdout 求和程序 |
| `c/undefined_symbol.c` | 链接期 undefined reference（无位置诊断） |
| `c/cmake/multi_target/` | CMake 多可执行目标（歧义拒绝 + `--target` 选择） |
| `cpp/syntax/` | 缺分号 |
| `cpp/templates/` | `push_back("string")` 模板/类型错误（映射 Cpp 命名空间知识点） |
| `cpp/runnable/` | 可运行程序 |
| `cpp/cmake/hello/` | CMake C++ 单目标项目 |
| `python/syntax/` | 未闭合括号的 SyntaxError |
| `python/indentation/` | 缩进不一致的 IndentationError（py_compile `Sorry:` 简式） |
| `python/runtime/` | 运行时 ZeroDivisionError（runtime_error 证据） |
| `python/project/` | 入口项目与 pytest 项目（声明 pytest、`--entry` 选择入口） |
| `kb/` | 知识库固定 fixture（manifest + chunks，含错误码块与重复块），测试不依赖公网 |

对应测试：`tests/language_tests.rs`（识别与歧义拒绝）、
`tests/native_backend_tests.rs`、`tests/python_backend_tests.rs`、
`tests/compat_tests.rs`（旧 Rust 会话/画像兼容加载）、`tests/kb_tests.rs`。
