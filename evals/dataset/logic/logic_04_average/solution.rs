use std::io::Read;

fn main() {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    let nums: Vec<i32> = input
        .split_whitespace()
        .map(|t| t.parse().unwrap())
        .collect();
    let avg = nums.iter().sum::<i32>() as f64 / nums.len() as f64;
    println!("{avg:.1}");
}
