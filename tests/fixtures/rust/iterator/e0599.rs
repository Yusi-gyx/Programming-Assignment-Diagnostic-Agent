fn main() {
    let values = vec![1, 2, 3];
    let doubled: Vec<_> = values.map(|value| value * 2).collect();
    println!("{doubled:?}");
}
