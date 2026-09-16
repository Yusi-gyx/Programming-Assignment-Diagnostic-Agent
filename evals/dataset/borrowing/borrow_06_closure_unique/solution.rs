fn main() {
    let mut hits = 0;
    let mut record = || hits += 1;
    record();
    println!("{hits}");
}
