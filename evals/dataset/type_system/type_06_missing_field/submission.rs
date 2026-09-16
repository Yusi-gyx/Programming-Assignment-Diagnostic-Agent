struct Student {
    name: String,
    score: i32,
}

fn main() {
    let s = Student { name: String::from("Li") };
    println!("{}: {}", s.name, s.score);
}
