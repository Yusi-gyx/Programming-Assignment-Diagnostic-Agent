fn greeting(name: &String) -> String {
    name.clone()
}

fn main() {
    let who = String::from("Ada");
    println!("{}", greeting(&who));
}
