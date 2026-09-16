use std::io::Read;

fn main() {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    let mut total: u8 = 0;
    for token in input.split_whitespace() {
        total += token.parse::<u8>().unwrap();
    }
    println!("{total}");
}
