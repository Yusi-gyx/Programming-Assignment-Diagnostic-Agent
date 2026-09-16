fn main() {
    let maybe = Some(5);
    let result = match maybe {
        Some(value) | None => value,
    };
    println!("{result}");
}
