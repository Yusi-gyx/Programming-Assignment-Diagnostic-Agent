fn main() {
    let mut scores = vec![80];
    let first = &mut scores;
    let second = &mut scores;
    first.push(90);
    second.push(70);
    println!("{scores:?}");
}
