struct Score {
    value: i32,
}

fn reset(target: &mut Score) {
    target.value = 0;
}

fn main() {
    let mut s = Score { value: 90 };
    reset(&mut s);
    println!("{}", s.value);
}
