use std::io::Read;

fn main() {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    let n: u32 = input.trim().parse().unwrap();
    let mut product: u64 = 1;
    for i in 2..=n {
        product *= i as u64;
    }
    println!("{product}");
}
