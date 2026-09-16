use std::io::Read;

fn main() {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    let mut total: i32 = 0;
    for token in input.split_whitespace() {
        total += token.parse::<i32>().unwrap();
    }
    println!("{total}");
}
