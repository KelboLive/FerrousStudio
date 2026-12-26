//! Tries every graphics card's encoder and prints the report.
fn main() {
    #[cfg(windows)]
    println!(
        "{}",
        ferrous_mf_encode::check::run(std::path::Path::new("."))
    );
    #[cfg(not(windows))]
    println!("Windows only.");
}
