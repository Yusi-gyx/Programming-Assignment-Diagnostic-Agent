fn main() {
    let doubled: Vec<i32> = (1..=5).map(|x| x * 2).collect();
    println!("{}", doubled.len());
}
