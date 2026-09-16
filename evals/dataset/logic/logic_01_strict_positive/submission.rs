use std::io::Read;

fn main() {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    let count = input
        .split_whitespace()
        .filter(|token| token.parse::<i32>().map(|n| n >= 0).unwrap_or(false))
        .count();
    println!("{count}");
}
