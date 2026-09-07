# Rust 题目：学生成绩统计器

请修复并完成 `student.rs`，实现一个简单的学生成绩统计程序。

## 数据结构

程序使用以下结构体表示学生：

```rust
struct Student {
    name: String,
    scores: Vec<u32>,
}
```

每门成绩的有效范围是 `0..=100`。

## 功能要求

1. 实现 `average(scores: &[u32]) -> Option<f64>`：
   - 成绩列表为空时返回 `None`；
   - 否则返回所有成绩的算术平均值；
   - 计算结果必须保留浮点精度，不能进行整数除法。

2. 实现 `add_bonus(student: &mut Student, bonus: u32)`：
   - 给该学生的每门成绩增加 `bonus` 分；
   - 增加后的成绩最高为 `100`；
   - 即使 `bonus` 很大，也不能发生整数溢出。

3. 实现 `best_student(students: &[Student]) -> Option<&str>`：
   - 忽略没有任何成绩的学生；
   - 返回平均分最高的学生姓名；
   - 如果有多名学生平均分相同，返回输入顺序中最靠前的学生；
   - 如果没有任何学生拥有成绩，返回 `None`。

4. 实现 `summarize(students: &[Student]) -> Vec<String>`：
   - 为每名学生生成一行摘要；
   - 有成绩时格式为 `姓名: 平均分`，平均分固定显示两位小数；
   - 没有成绩时格式为 `姓名: N/A`。

5. `main` 函数中应创建以下数据：
   - Alice：`80, 90, 100`
   - Bob：`70, 75`，随后给每门成绩加 `5` 分
   - Carol：没有成绩

   然后打印所有摘要，并打印最佳学生。

## 预期输出

```text
Alice: 90.00
Bob: 77.50
Carol: N/A
Best student: Alice
```

## 限制

- 只能使用 Rust 标准库；
- 不要删除上述函数，也不要绕过其返回值直接写死输出；
- 最终代码必须能够通过 `rustc student.rs` 编译，并正确处理空列表、并列平均分以及加分上限。
