#[path = "../catalog.rs"]
mod catalog;

use std::process::ExitCode;

fn main() -> ExitCode {
    let result = catalog::collect();
    match serde_json::to_string(&result) {
        Ok(json) => {
            println!("{json}");
            ExitCode::SUCCESS
        }
        Err(_) => {
            println!(r#"{{"agents":[]}}"#);
            ExitCode::FAILURE
        }
    }
}
