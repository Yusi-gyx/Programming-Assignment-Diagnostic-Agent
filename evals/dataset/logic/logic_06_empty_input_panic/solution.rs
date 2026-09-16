use std::io::Read;

fn main() {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    let value = input
        .split_whitespace()
        .next()
        .and_then(|token| token.parse::<i32>().ok())
        .unwrap_or(0);
    println!("{value}");
}
