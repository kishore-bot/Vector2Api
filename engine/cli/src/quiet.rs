// The print macros of every program that writes to a terminal or a pipe. Those of
// std panic when the reader is gone (`vector2 list | head`). These drop the text,
// so the work goes on and the exit code stays the real one. SIGPIPE stays ignored:
// its default would also kill a command whose database closes a connection.
// Each crate root takes this file with `include!`, before its `mod` lines.

#[allow(unused_macros)]
macro_rules! print {
    ($($text:tt)*) => {{
        use ::std::io::Write as _;
        let _ = ::std::write!(::std::io::stdout(), $($text)*);
    }};
}

#[allow(unused_macros)]
macro_rules! println {
    ($($text:tt)*) => {{
        use ::std::io::Write as _;
        let _ = ::std::writeln!(::std::io::stdout(), $($text)*);
    }};
}

#[allow(unused_macros)]
macro_rules! eprint {
    ($($text:tt)*) => {{
        use ::std::io::Write as _;
        let _ = ::std::write!(::std::io::stderr(), $($text)*);
    }};
}

#[allow(unused_macros)]
macro_rules! eprintln {
    ($($text:tt)*) => {{
        use ::std::io::Write as _;
        let _ = ::std::writeln!(::std::io::stderr(), $($text)*);
    }};
}
