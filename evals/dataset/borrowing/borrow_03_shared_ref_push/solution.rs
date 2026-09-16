fn add_bonus(bonus: &mut Vec<i32>) {
    bonus.push(100);
}

fn main() {
    let mut extra = vec![10];
    add_bonus(&mut extra);
    println!("{extra:?}");
}
