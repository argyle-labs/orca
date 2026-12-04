use std::io::Read;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut stdin = String::new();
    if args.first().is_some_and(|a| a == "persist")
        && let Err(e) = std::io::stdin()
            .take(wol::helper::MAX_STDIN as u64 + 1)
            .read_to_string(&mut stdin)
    {
        eprintln!("orca-wol: read stdin: {e}");
        return ExitCode::from(2);
    }
    if stdin.len() > wol::helper::MAX_STDIN {
        eprintln!(
            "orca-wol: stdin is longer than {} bytes",
            wol::helper::MAX_STDIN
        );
        return ExitCode::from(2);
    }
    let wired = wol::wired_interfaces(std::path::Path::new(wol::SYS_CLASS_NET));
    let outcome = wol::helper::parse(&args, &wired, &stdin).and_then(|r| wol::helper::run(&r));
    match outcome {
        Ok(done) => {
            println!("{done}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("orca-wol: {e:#}");
            ExitCode::FAILURE
        }
    }
}
