fn main() {
    let names = vec!["Ada", "Linus", "Grace"];
    for name in &names {
        println!("{name}");
    }
    println!("{}", names.len());
}
