#![forbid(unsafe_code)]
mod cli;

use std::io::{self, Write};

fn main() {
    let mut output = io::BufWriter::new(io::stdout().lock());
    let status = match cli::run(std::env::args_os().skip(1), &mut output) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("{error}");
            2
        }
    };
    if let Err(error) = output.flush() {
        eprintln!("io flush report: {error}");
        std::process::exit(2);
    }
    std::process::exit(status);
}
