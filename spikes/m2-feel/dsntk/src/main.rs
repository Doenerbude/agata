// Usage: spike-dsntk nest <n> | expr <feel>
use std::time::Instant;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let src = if a[1] == "nest" {
        let n: usize = a[2].parse().unwrap();
        format!("{}1{}", "(".repeat(n), ")".repeat(n))
    } else {
        a[2].clone()
    };
    // 2 MiB stack, as on a Tokio worker thread.
    std::thread::Builder::new().stack_size(2 << 20).spawn(move || {
        let scope = dsntk_feel::FeelScope::default();
        let t = Instant::now();
        match dsntk_feel_parser::parse_expression(&scope, &src, false) {
            Ok(node) => {
                println!("parsed {:?}", t.elapsed());
                let v = dsntk_feel_evaluator::evaluate(&scope, &node).to_string();
                println!("eval {:?}: {}", t.elapsed(), v.chars().take(120).collect::<String>());
            }
            Err(e) => println!("parse error {:?}: {}", t.elapsed(), e.to_string().chars().take(200).collect::<String>()),
        }
    }).unwrap().join().unwrap();
}
