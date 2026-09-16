fn describe(value: Option<i32>) -> String {
    match value {
        Some(n) => format!("got {n}"),
    }
}

fn main() {
    println!("{}", describe(None));
}
