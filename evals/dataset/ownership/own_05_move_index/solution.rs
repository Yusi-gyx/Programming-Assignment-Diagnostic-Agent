fn first_item(items: &Vec<String>) -> String {
    items[0].clone()
}

fn main() {
    let list = vec![String::from("a"), String::from("b")];
    println!("{}", first_item(&list));
}
