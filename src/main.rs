fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = vital::cli::run_cli(&args);
    std::process::exit(code);
}
