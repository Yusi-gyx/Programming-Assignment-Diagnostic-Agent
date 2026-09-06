use std::io::{self, Read};

fn main() {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input).unwrap();
    let limit: i32 = input.trim().parse().unwrap();
    let sum: i32 = (0..limit).sum();
    println!("{sum}");
}
