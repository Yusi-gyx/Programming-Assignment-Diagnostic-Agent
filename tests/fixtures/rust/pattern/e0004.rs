enum State {
    Ready,
    Pending,
}

fn label(state: State) -> &'static str {
    match state {
        State::Ready => "ready",
    }
}

fn main() {
    println!("{}", label(State::Pending));
}
