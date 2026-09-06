use std::io::{self, Read};

fn sum(input: &str) -> i64 {
    input
        .split_whitespace()
        .filter_map(|value| value.parse::<i64>().ok())
        .sum()
}

fn main() {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input).unwrap();
    println!("{}", sum(&input));
}

#[cfg(test)]
mod tests {
    use super::sum;

    #[test]
    fn sums_signed_values() {
        assert_eq!(sum("1 -2 4"), 3);
    }
}
