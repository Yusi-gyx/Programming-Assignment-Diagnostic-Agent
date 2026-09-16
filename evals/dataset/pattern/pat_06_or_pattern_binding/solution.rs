fn main() {
    let maybe = Some(5);
    let result = match maybe {
        Some(value) => value,
        None => 0,
    };
    println!("{result}");
}
