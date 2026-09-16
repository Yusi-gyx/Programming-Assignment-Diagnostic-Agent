fn average(values: Vec<i32>) -> f64 {
    values.iter().sum::<i32>() as f64 / values.len() as f64
}

fn main() {
    let scores = vec![90, 80, 70];
    println!("{}", average(scores));
    println!("{:?}", scores);
}
