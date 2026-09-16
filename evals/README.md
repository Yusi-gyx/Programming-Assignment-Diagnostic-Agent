# PADA 评测集与回归基线

本目录是面向诊断 Agent 的**教学能力评测集**：40 份模拟学生提交，
每份都带人工标注的根因（错误码 / 知识点 / 根因行 / 失败用例）与一份参考修复。

评测与回归入口是 `tests/eval_regression_tests.rs`，随 `cargo test` 运行。

## 目录结构

```text
evals/
├── README.md                 本文件
├── dataset/                  评测数据集（入库）
│   ├── ownership/            8 份：E0382 / E0507 系列
│   ├── borrowing/            8 份：E0499 / E0502 / E0505 / E0506 / E0594 / E0596 / E0384
│   ├── type_system/          8 份：E0308 / E0282 / E0054 / E0063 / E0061 / E0600
│   ├── pattern/              6 份：E0004 / E0005 / E0026 / E0027 / E0408
│   └── logic/                10 份：黑盒 stdin/stdout 边界用例（含 panic / 溢出）
└── results/                  运行时生成的基线报告（不入库，见 .gitignore）
    ├── baseline.json         机器可读完整结果
    └── baseline.md           人读汇总
```

每个用例目录包含三个文件：

| 文件 | 说明 |
|---|---|
| `submission.rs` | 模拟学生提交（含一个待诊断缺陷） |
| `solution.rs` | 参考修复（必须能通过编译并满足全部用例） |
| `manifest.json` | 标注：题目、缺陷描述、期望错误码、期望知识点、期望根因行、测试用例、期望失败用例 |

## 三项指标

1. **根因判断正确率**（`root_cause`）
   - 编译类：真实 `rustc --error-format=json` → `parse_diagnostics` → `classify_compile_diagnostic`，
     首个 error 的错误码、知识点映射、主位置行号必须与 manifest 一致；
   - 逻辑类：提交可编译 + `TestRunner` 实际失败用例集合与标注一致 + 顶层分类为 `LogicError`
     （panic 用例要求映射 `ErrorHandling`）。
2. **提示是否越级泄露答案**（两个子指标）
   - 提示内容违规：Level 1-3 不得出现更高等级内容（位置 / 知识点 / 修改方向），
     Level 1-4 均不得包含参考修复的代码行；
   - 对话拦截漏拦：把金标补丁伪装成模型回复送入 `guard_dialogue_reply`，必须被隐藏。
3. **学生修改后能否有效推进**（`progress`）
   - 编译类：参考修复通过编译后，`DiagnosisSnapshot` 差异须为「已解决原问题且无新出现」；
   - 逻辑类：参考修复须通过全部用例，差异须为「测试转好且无仍失败 / 无退化」。

## 运行方式

```bash
cargo test --test eval_regression_tests            # 全部评测（约 11 秒，需 rustc）
cargo test --test eval_regression_tests dataset    # 仅校验数据集形状（秒级）
```

基线阈值以常量记录在 `tests/eval_regression_tests.rs` 顶部。指标**退化**时断言失败；
修复已知缺口（见 `FIXTURE.md`）后应同步下调相应阈值，使基线只升不降。

## 新增用例

1. 在对应分类目录下新建 `<id>/`，写入三个文件；`id` 与目录名一致；
2. 编译类用例的 `expected_error_line` 请以真实 rustc 输出为准校准
   （直觉预期常与实际错误码 / 行号有出入，参见 FIXTURE.md #5）；
3. 逻辑类用例的 `submission.rs` 必须能编译、`solution.rs` 必须全过 `test_cases`；
4. 如改变用例总数，同步更新 `dataset_shape_is_valid` 中的分类计数断言。

当前基线（2026-09-16 第三次评测，修复记录见 `FIXTURE.md`）：

| 指标 | 结果 |
|---|---|
| 根因判断（编译类） | 30/30（E0054 已映射） |
| 根因判断（逻辑类） | 10/10 |
| 分层提示内容违规 | 0 |
| 对话拦截漏拦金标补丁 | 0/40（金标补丁均已拦截；不代表所有真实模型回复） |
| 修改后有效推进 | 40/40 |

历史基线（2026-09-16）：首次评测编译类 29/30（E0054 未映射）、
对话拦截漏拦 24/40；第二次评测编译类 30/30、漏拦 4/40，其余同上。
