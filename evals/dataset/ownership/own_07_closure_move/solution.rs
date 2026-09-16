fn main() {
    let data = vec![1, 2, 3];
    let summarize = || println!("{data:?}");
    summarize();
    println!("{}", data.len());
}
