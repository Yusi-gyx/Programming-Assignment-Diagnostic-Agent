#[derive(Debug)]
struct Student {
    name: String,
    scores: Vec<u32>,
}

fn average(scores: &[u32]) -> Option<f64> {
    if scores.is_empty() {
        return None;
    }

    let total: u32 = scores.iter().sum();
    Some(total / scores.len() as u32)
}

fn add_bonus(student: &Student, bonus: u32) {
    for score in &mut student.scores {
        *score = (*score + bonus).min(100);
    }
}

fn best_student(students: &[Student]) -> Option<&str> {
    students
        .iter()
        .filter(|student| !student.scores.is_empty())
        .max_by_key(|student| average(&student.scores).unwrap_or(0.0))
        .map(|student| student.name)
}

fn summarize(students: &[Student]) -> Vec<String> {
    students
        .iter()
        .map(|student| {
            let avg = average(&student.scores).unwrap_or("N/A");
            format!("{}: {:.2}", student.name, avg)
        })
        .collect()
}

fn main() {
    let students = vec![
        Student {
            name: "Alice".to_string(),
            scores: vec![80, 90, 100],
        },
        Student {
            name: "Bob".to_string(),
            scores: vec![70, 75],
        },
        Student {
            name: "Carol".to_string(),
            scores: vec![],
        },
    ];

    add_bonus(&students[1], 5);

    for line in summarize(&students) {
        println!("{line}");
    }

    println!("Best student: {}", best_student(&students));
}
