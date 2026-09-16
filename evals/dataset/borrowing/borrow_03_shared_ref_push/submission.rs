fn add_bonus(bonus: &Vec<i32>) {
    bonus.push(100);
}

fn main() {
    let mut extra = vec![10];
    add_bonus(&extra);
    println!("{extra:?}");
}
