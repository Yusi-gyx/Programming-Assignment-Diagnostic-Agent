fn describe(value: Option<i32>) -> String {
    match value {
        Some(n) => format!("got {n}"),
        None => String::from("empty"),
    }
}

fn main() {
    println!("{}", describe(None));
}
