use std::io::Read;

fn main() {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    let mut lines = input.lines();
    let target: i32 = lines.next().unwrap().trim().parse().unwrap();
    let nums: Vec<i32> = lines
        .next()
        .unwrap()
        .split_whitespace()
        .map(|t| t.parse().unwrap())
        .collect();
    let found = nums.iter().rposition(|n| *n == target);
    println!("{}", found.map(|i| i as i32).unwrap_or(-1));
}
