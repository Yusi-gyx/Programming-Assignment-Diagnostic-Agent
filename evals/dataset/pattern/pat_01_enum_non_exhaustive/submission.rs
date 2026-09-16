enum Shape {
    Circle(f64),
    Rect(f64, f64),
}

fn area(shape: Shape) -> f64 {
    match shape {
        Shape::Circle(r) => 3.14 * r * r,
    }
}

fn main() {
    println!("{}", area(Shape::Rect(2.0, 3.0)));
}
