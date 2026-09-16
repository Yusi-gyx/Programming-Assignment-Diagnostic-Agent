use std::io::Read;

fn main() {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    let nums: Vec<i32> = input
        .split_whitespace()
        .map(|t| t.parse().unwrap())
        .collect();
    let mut sorted = true;
    for i in 0..nums.len() - 1 {
        if nums[i] >= nums[i + 1] {
            sorted = false;
        }
    }
    println!("{}", if sorted { "sorted" } else { "unsorted" });
}
