#[derive(Debug)]
struct Item {
    name: String,
    count: i32,
}

fn main() {
    let item = Item { name: String::from("pen"), count: 3 };
    let name = item.name;
    println!("{name}");
    println!("{item:?}");
}
