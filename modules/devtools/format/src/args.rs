//! The command line.

pub const HELP: &str = "vector2 format: lays out Python and removes what is certainly unused.

  format [PATH..]          changes the files. Without PATH: everything below this folder
  format --check           writes nothing; exit 1 when a file would change
  format --diff            writes nothing; shows what would change
  format --stdin NAME      reads the text of the file NAME, writes the new text (editors)
  format --json            one line in the form of `vector2 check --json`

Exit codes: 0 fine, 1 --check found a file to change, 2 a file was left as it is
or the command could not run.
Settings: vector.format.toml, table [format], keys line and quotes.
Files that Git ignores, .venv and made files are not changed.
Keep a line with `# vector2: keep` or `# noqa`.";

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Args {
    pub paths: Vec<String>,
    pub check: bool,
    pub diff: bool,
    pub json: bool,
    /// The name of the file whose text comes on standard input.
    pub stdin: Option<String>,
}

/// # Errors
/// The command line is wrong. The text says what to change.
pub fn parse(words: &[String]) -> Result<Args, String> {
    let mut args = Args::default();
    let mut words = words.iter();
    let mut only_paths = false;
    while let Some(word) = words.next() {
        match word.as_str() {
            word if only_paths || !word.starts_with('-') => args.paths.push(word.to_owned()),
            "--" => only_paths = true,
            "--check" => args.check = true,
            "--diff" => args.diff = true,
            "--json" => args.json = true,
            "--stdin" => {
                let name = words.next().ok_or("--stdin needs the name of the file")?;
                args.stdin = Some(name.clone());
            }
            other => return Err(format!("unknown option {other}. See vector2 format --help")),
        }
    }
    if args.stdin.is_some() && !args.paths.is_empty() {
        return Err("--stdin takes one file name: leave out the paths".to_owned());
    }
    if args.json && args.diff {
        return Err("--diff is text for a person: leave out --json or --diff".to_owned());
    }
    Ok(args)
}
