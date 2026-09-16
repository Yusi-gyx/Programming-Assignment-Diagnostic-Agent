use std::io::Read;

fn main() {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    let n: i32 = input.trim().parse().unwrap();
    let mut total = 0;
    for i in 1..=n {
        total += i;
    }
    println!("{total}");
}
