fn first_even(values: &[i32]) -> Option<i32> {
    values.iter().find(|value| **value % 2 == 0)
}

fn main() {}
