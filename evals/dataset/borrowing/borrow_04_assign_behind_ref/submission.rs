struct Score {
    value: i32,
}

fn reset(target: &Score) {
    target.value = 0;
}

fn main() {
    let mut s = Score { value: 90 };
    reset(&s);
    println!("{}", s.value);
}
