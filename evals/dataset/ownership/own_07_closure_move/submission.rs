fn main() {
    let data = vec![1, 2, 3];
    let summarize = move || println!("{data:?}");
    summarize();
    println!("{}", data.len());
}
