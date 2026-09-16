struct Student {
    name: String,
    score: i32,
}

fn main() {
    let s = Student { name: String::from("Li"), score: 92 };
    println!("{}: {}", s.name, s.score);
}
