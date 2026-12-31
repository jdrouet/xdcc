use std::io::Write;
use std::process::ExitCode;

fn main() -> std::io::Result<ExitCode> {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--version")
    {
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
