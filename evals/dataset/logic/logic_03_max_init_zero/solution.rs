use std::io::Read;

fn main() {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    let mut best = i32::MIN;
    for token in input.split_whitespace() {
        let n: i32 = token.parse().unwrap();
        if n > best {
            best = n;
        }
    }
    println!("{best}");
}
