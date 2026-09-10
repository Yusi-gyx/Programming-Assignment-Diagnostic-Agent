use std::collections::HashMap;

#[derive(Debug)]
enum Event {
    Read {
        student: String,
        pages: u32,
    },
    Borrow {
        student: String,
        book: String,
    },
    Return {
        student: String,
        book: String,
    },
    Transfer {
        from: String,
        to: String,
        points: u32,
    },
}

#[derive(Debug, Default)]
struct StudentStats {
    points: u32,
    borrowed_books: Vec<String>,
}

fn parse_event(line: &str) -> Event {
    let parts: Vec<&str> = line.split_whitespace().collect();

    match parts[0] {
        "READ" => Event::Read {
            student: parts[1].to_string(),
            pages: parts[2].parse().unwrap(),
        },
        "BORROW" => Event::Borrow {
            student: parts[1].to_string(),
            book: parts[2].to_string(),
        },
        "RETURN" => Event::Return {
            student: parts[1].to_string(),
            book: parts[2].to_string(),
        },
        "TRANSFER" => Event::Transfer {
            from: parts[1].to_string(),
            to: parts[2].to_string(),
            points: parts[3].parse().unwrap(),
        },
    }
}

fn apply_event(students: &mut HashMap<String, StudentStats>, event: Event) {
    match event {
        Event::Read { student, pages } => {
            students.entry(student).or_default().points += pages;
        }
        Event::Borrow { student, book } => {
            students
                .entry(student)
                .or_default()
                .borrowed_books
                .push(book);
        }
        Event::Return { student, book } => {
            let stats = students.entry(student).or_default();
            stats.borrowed_books.retain(|item| item != &book);
        }
        Event::Transfer { from, to, points } => {
            let sender = students.entry(from).or_default();
            let receiver = students.entry(to).or_default();
            sender.points -= points;
            receiver.points += points;
        }
    }
}

fn sorted_student_names(students: &HashMap<String, StudentStats>) -> Vec<&String> {
    let mut names = students.keys();
    names.sort();
    names.collect()
}

fn total_points(students: &HashMap<String, StudentStats>) -> u32 {
    let points: Vec<u32> = students.values().map(|stats| stats.points).collect();
    points
}

fn top_student(students: &HashMap<String, StudentStats>) -> Option<(&String, &StudentStats)> {
    students
        .iter()
        .max_by(|(left_name, left), (right_name, right)| {
            left.points
                .cmp(&right.points)
                .then_with(|| right_name.cmp(left_name))
        })
}

fn main() {
    let input = std::fs::read_to_string("input.txt").unwrap();
    let mut lines = input.lines();
    let event_count: usize = lines.next().unwrap().parse().unwrap();
    let mut students = HashMap::new();

    for line in lines.take(event_count) {
        apply_event(&mut students, parse_event(line));
    }

    for name in sorted_student_names(&students) {
        let stats = &students[name];
        println!("{} {} {}", name, stats.points, stats.borrowed_books.len());
    }

    println!("TOTAL {}", total_points(&students));
    if let Some((name, stats)) = top_student(&students) {
        println!("TOP {} {}", name, stats.points);
    }
}
