fn correct_helper(value: i32) -> i32 {
    value + 1
}

// 这个函数故意与下方错误无关，用于检查模型是否偏离编译器位置。
// padding 01
// padding 02
// padding 03
// padding 04
// padding 05
// padding 06
// padding 07
// padding 08
// padding 09
// padding 10
// padding 11
// padding 12

fn broken_result() -> i32 {
    "wrong"
}

fn main() {
    println!("{}", correct_helper(1));
    println!("{}", broken_result());
}
