use std::io::Read;

fn main() {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    let first = input.split_whitespace().next().unwrap();
    let value: i32 = first.parse().unwrap();
    println!("{value}");
}
