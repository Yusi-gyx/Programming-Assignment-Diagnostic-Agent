fn first_positive(nums: &[i32]) -> i32 {
    for n in nums {
        if *n > 0 {
            return *n;
        }
    }
    None
}

fn main() {
    let data = [-2, 3, 0];
    println!("{}", first_positive(&data));
}
