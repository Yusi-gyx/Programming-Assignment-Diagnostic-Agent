fn total(values: Vec<i32>) -> i32 {
    values.iter().sum()
}

fn main() {
    let marks = vec![2, 4, 6];
    let sum = total(marks);
    println!("sum={sum} count={}", marks.len());
}
