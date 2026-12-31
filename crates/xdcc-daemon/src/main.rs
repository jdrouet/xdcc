use std::io::Write;
use std::process::ExitCode;

fn main() -> std::io::Result<ExitCode> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if matches!(args.as_slice(), [arg] if arg == "--version") {
        writeln!(
            std::io::stdout(),
            "{} {}",
            env!("CARGO_PKG_NAME"),
            env!("CARGO_PKG_VERSION")
        )?;
        Ok(ExitCode::SUCCESS)
    } else {
        writeln!(std::io::stderr(), "usage: xdcc-daemon --version")?;
        Ok(ExitCode::from(2))
    }
}
