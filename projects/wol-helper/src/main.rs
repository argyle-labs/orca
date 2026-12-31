use std::io::{Read, Write};
use std::process::ExitCode;

struct Refusal {
    message: String,
    code: ExitCode,
}

fn main() -> ExitCode {
    match run() {
        Ok(done) => report(&mut std::io::stdout().lock(), &done, ExitCode::SUCCESS),
        Err(refusal) => report(
            &mut std::io::stderr().lock(),
            &format!("orca-wol: {}", refusal.message),
            refusal.code,
        ),
    }
}

fn report(out: &mut impl Write, line: &str, code: ExitCode) -> ExitCode {
    match writeln!(out, "{line}") {
        Ok(()) => code,
        Err(_) => ExitCode::FAILURE,
    }
}

fn run() -> Result<String, Refusal> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let stdin = if args.first().is_some_and(|a| a == "persist") {
        read_stdin()?
    } else {
        String::new()
    };
    let wired = wol::wired_interfaces(std::path::Path::new(wol::SYS_CLASS_NET));
    wol::helper::parse(&args, &wired, &stdin)
        .and_then(|r| wol::helper::run(&r))
        .map_err(|e| Refusal {
            message: format!("{e:#}"),
            code: ExitCode::FAILURE,
        })
}

fn read_stdin() -> Result<String, Refusal> {
    let usage = |message: String| Refusal {
        message,
        code: ExitCode::from(2),
    };
    let limit = u64::try_from(wol::helper::MAX_STDIN + 1).unwrap_or(u64::MAX);
    let mut stdin = String::new();
    std::io::stdin()
        .take(limit)
        .read_to_string(&mut stdin)
        .map_err(|e| usage(format!("read stdin: {e}")))?;
    if stdin.len() > wol::helper::MAX_STDIN {
        return Err(usage(format!(
            "stdin is longer than {} bytes",
            wol::helper::MAX_STDIN
        )));
    }
    Ok(stdin)
}
