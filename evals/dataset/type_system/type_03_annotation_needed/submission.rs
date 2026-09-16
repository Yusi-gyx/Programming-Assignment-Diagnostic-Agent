fn main() {
    let doubled = (1..=5).map(|x| x * 2).collect();
    println!("{}", doubled.len());
}
