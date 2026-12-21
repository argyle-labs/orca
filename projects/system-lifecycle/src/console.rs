use std::fmt::Arguments;
use std::io::Write;

pub(crate) fn line(args: Arguments<'_>) {
    write_line(std::io::stdout().lock(), args);
}

pub(crate) fn err_line(args: Arguments<'_>) {
    write_line(std::io::stderr().lock(), args);
}

fn write_line(mut sink: impl Write, args: Arguments<'_>) {
    if let Err(e) = writeln!(sink, "{args}") {
        tracing::debug!(error = %e, "console write failed");
    }
}

macro_rules! say {
    ($($arg:tt)*) => {
        $crate::console::line(format_args!($($arg)*))
    };
}

macro_rules! say_err {
    ($($arg:tt)*) => {
        $crate::console::err_line(format_args!($($arg)*))
    };
}

pub(crate) use {say, say_err};
