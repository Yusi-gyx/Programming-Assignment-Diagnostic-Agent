fn main() {
    let mut scores = vec![80];
    {
        let first = &mut scores;
        first.push(90);
    }
    {
        let second = &mut scores;
        second.push(70);
    }
    println!("{scores:?}");
}
