//! Version console de Fidelis Copy (scripts, planificateur, Windows Server).
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) = fidelis_copy::engine::vss::helper_main(&args) {
        std::process::exit(code);
    }
    std::process::exit(fidelis_copy::cli::main(args));
}
