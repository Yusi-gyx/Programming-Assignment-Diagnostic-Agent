# 阅读小组积分与借阅统计

学校阅读小组需要根据一天内发生的事件，统计每名成员的阅读积分和当前借阅数量。

请编写一个 Rust 程序处理以下四种事件：

- `READ <student> <pages>`：成员阅读了 `pages` 页，增加等量积分；
- `BORROW <student> <book>`：成员借阅一本书；
- `RETURN <student> <book>`：成员归还一本书；
- `TRANSFER <from> <to> <points>`：一名成员向另一名成员转让积分。

输入的第一行是事件数量 `n`，接下来有 `n` 行事件。成员名和书名均为不含空格的 ASCII 字符串，页数和积分为非负整数。保证归还的书此前已由该成员借阅，积分转让后转出者的积分不会为负。

## 输出要求

按成员名的字典序输出每名出现过的成员：

```text
<student> <points> <borrowed_count>
```

然后输出所有成员的积分总和：

```text
TOTAL <total_points>
```

最后输出积分最高的成员；积分相同时选择成员名中字典序更小者：

```text
TOP <student> <points>
```

## 示例输入

```text
8
READ alice 120
READ bob 80
BORROW alice rust_book
TRANSFER alice bob 20
BORROW bob algorithms
RETURN alice rust_book
READ carol 100
BORROW carol systems
```

## 示例输出

```text
alice 100 0
bob 100 1
carol 100 1
TOTAL 300
TOP alice 100
```

## 实现提示

可以用 `enum` 表示事件，用 `struct` 保存单个成员的状态，并用 `HashMap` 管理全部成员。注意转让事件会同时修改两名成员的数据。
