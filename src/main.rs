//! The vground executable. All of it is in lib.rs, so that vground-drop can
//! carry the same code and work where it was copied alone.

fn main() -> std::process::ExitCode {
    vground::cli(std::env::args().skip(1).collect(), "vground --fetch")
}
