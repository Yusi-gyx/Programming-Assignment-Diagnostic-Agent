//! 确定性行级 Diff 生成（LCS），用于错题本展示修复前后代码变化。

/// 计算 `before` 到 `after` 的紧凑统一行级差异（仅展示变更及前后 1 行上下文）。
pub fn unified_line_diff(before: &str, after: &str) -> String {
    let a: Vec<&str> = before.lines().collect();
    let b: Vec<&str> = after.lines().collect();
    let m = a.len();
    let n = b.len();

    // 防止极大源码占用过高内存：超过 400 行时退化为简单首尾变化摘要。
    if m.saturating_mul(n) > 160_000 {
        return format!(
            "--- 修改前 ({m} 行)\n+++ 修改后 ({n} 行)\n（文件较长，已省略逐行完整对比）\n"
        );
    }

    let mut dp = vec![vec![0usize; n + 1]; m + 1];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            if a[i] == b[j] {
                dp[i][j] = dp[i + 1][j + 1] + 1;
            } else {
                dp[i][j] = dp[i + 1][j].max(dp[i][j + 1]);
            }
        }
    }

    #[derive(Clone, Copy)]
    enum Op<'a> {
        Same(&'a str),
        Remove(&'a str),
        Add(&'a str),
    }

    let mut ops = Vec::with_capacity(m + n);
    let (mut i, mut j) = (0, 0);
    while i < m && j < n {
        if a[i] == b[j] {
            ops.push(Op::Same(a[i]));
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            ops.push(Op::Remove(a[i]));
            i += 1;
        } else {
            ops.push(Op::Add(b[j]));
            j += 1;
        }
    }
    while i < m {
        ops.push(Op::Remove(a[i]));
        i += 1;
    }
    while j < n {
        ops.push(Op::Add(b[j]));
        j += 1;
    }

    let is_changed: Vec<bool> = ops.iter().map(|op| !matches!(op, Op::Same(_))).collect();
    if !is_changed.iter().any(|&c| c) {
        return String::new();
    }

    let mut out = String::from("--- 修改前\n+++ 修改后\n");
    let mut skipped = false;
    for (idx, op) in ops.iter().enumerate() {
        let near_change = is_changed[idx]
            || (idx > 0 && is_changed[idx - 1])
            || (idx + 1 < ops.len() && is_changed[idx + 1]);
        if !near_change {
            if !skipped {
                out.push_str("  ...\n");
                skipped = true;
            }
            continue;
        }
        skipped = false;
        match op {
            Op::Same(line) => {
                out.push_str("  ");
                out.push_str(line);
                out.push('\n');
            }
            Op::Remove(line) => {
                out.push_str("- ");
                out.push_str(line);
                out.push('\n');
            }
            Op::Add(line) => {
                out.push_str("+ ");
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_compact_diff_for_single_line_fix() {
        let before = "fn main() {\n    let x = 1;\n    x = 2;\n    println!(\"{x}\");\n}\n";
        let after = "fn main() {\n    let mut x = 1;\n    x = 2;\n    println!(\"{x}\");\n}\n";
        let diff = unified_line_diff(before, after);
        assert!(diff.contains("-     let x = 1;"), "{diff}");
        assert!(diff.contains("+     let mut x = 1;"), "{diff}");
        assert!(diff.contains("  fn main() {"), "{diff}");
    }
}
