fn main() {
    let mut hits = 0;
    let mut record = || hits += 1;
    let peek = &mut hits;
    record();
    println!("{peek}");
}
