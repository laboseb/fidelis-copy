//! Version console de Fidelis Copy (scripts, planificateur, Windows Server).
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(fidelis_copy::cli::main(args));
}
