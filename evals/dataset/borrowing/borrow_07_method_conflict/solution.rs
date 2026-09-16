struct Counter {
    n: i32,
}

impl Counter {
    fn current(&self) -> &i32 {
        &self.n
    }

    fn double(&mut self) {
        let snapshot = *self.current();
        self.n += snapshot;
        println!("{snapshot}");
    }
}

fn main() {
    let mut c = Counter { n: 5 };
    c.double();
    println!("{}", c.current());
}
