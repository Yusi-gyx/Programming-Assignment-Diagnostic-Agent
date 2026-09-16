struct Book {
    title: String,
    pages: i32,
}

fn main() {
    let b = Book { title: String::from("Rust"), pages: 250 };
    let Book { title, .. } = b;
    println!("{title}");
}
