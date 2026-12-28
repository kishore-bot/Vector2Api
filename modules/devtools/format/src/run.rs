//! One call of the command: which files, what happens to each, the exit code.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use similar::TextDiff;
use v2_studio_format::{Level, Problem};

use crate::args::Args;
use crate::files::{self, Tree};
use crate::gate::Gate;
use crate::pipeline::{self, Done};
use crate::project::Project;
use crate::report::{self, About};
use crate::ruff::Style;
use crate::{settings, write};

pub const CLEAN: u8 = 0;
pub const WOULD_CHANGE: u8 = 1;
pub const FAILED: u8 = 2;

/// A longer file is left as it is.
const MOST_SIZE: u64 = 8 << 20;

struct Session<'a> {
    args: &'a Args,
    root: PathBuf,
    style: Style,
    project: Project,
    problems: Vec<Problem>,
    changed: usize,
    refused: usize,
}

fn say(text: &str) -> Result<(), String> {
    match std::io::stdout().write_all(text.as_bytes()) {
        // The reader is gone: go on, so that the exit code stays the real one.
        Err(error) if error.kind() != std::io::ErrorKind::BrokenPipe => Err(error.to_string()),
        _ => Ok(()),
    }
}

fn limited(from: impl Read) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    from.take(MOST_SIZE + 1).read_to_end(&mut bytes).map_err(|error| format!("it cannot be read: {error}"))?;
    if bytes.len() as u64 > MOST_SIZE {
        return Err("it is longer than 8 MB".to_owned());
    }
    Ok(bytes)
}

pub(crate) fn utf8(bytes: &[u8]) -> Result<&str, String> {
    std::str::from_utf8(bytes).map_err(|_| "it is not UTF-8: save it as UTF-8".to_owned())
}

impl Session<'_> {
    fn refuse(&mut self, file: &str, why: impl std::fmt::Display) {
        self.refused += 1;
        let text = format!("left as it is: {why}");
        self.problems.push(report::problem("format.refused", Level::Error, file, text));
    }

    fn skip(&mut self, file: &str, why: &str) {
        self.problems.push(report::problem("format.skipped", Level::Info, file, why.to_owned()));
    }

    fn format(&self, file: &str, source: &str) -> Result<Done, String> {
        let gate = Gate { path: file, project: &self.project };
        pipeline::format(&self.root, gate, self.style, source)
    }

    /// Says what would change. `old` and `new` are the whole texts.
    fn show(&mut self, file: &str, old: &str, new: &str) -> Result<(), String> {
        if self.args.check {
            let text = "it would change. Run: vector2 format".to_owned();
            self.problems.push(report::problem("format.changes", Level::Warning, file, text));
        }
        if self.args.diff {
            let (a, b) = (format!("a/{file}"), format!("b/{file}"));
            say(&TextDiff::from_lines(old, new).unified_diff().header(&a, &b).to_string())?;
        }
        Ok(())
    }

    /// Formats one file of the disk. `named` when the user wrote its path.
    fn file(&mut self, file: &str, named: bool) -> Result<(), String> {
        let path = self.root.join(file);
        match std::fs::symlink_metadata(&path) {
            Ok(found) if found.is_file() => {}
            Ok(_) if named => return self.refuse_ok(file, "it is a link: name the file itself"),
            Ok(_) => {
                self.skip(file, "it is a link");
                return Ok(());
            }
            Err(error) => return self.refuse_ok(file, &format!("it cannot be read: {error}")),
        }
        let bytes = match std::fs::File::open(&path).map_err(|error| error.to_string()).and_then(limited) {
            Ok(bytes) => bytes,
            Err(why) => return self.refuse_ok(file, &why),
        };
        let source = match utf8(&bytes) {
            Ok(source) => source,
            Err(why) => return self.refuse_ok(file, &why),
        };
        if files::is_made(file, source) {
            if named {
                self.skip(file, "a tool made it");
            }
            return Ok(());
        }
        let done = match self.format(file, source) {
            Ok(done) => done,
            Err(why) => return self.refuse_ok(file, &why),
        };
        let mut now = source;
        if done.text() != source {
            if self.args.check || self.args.diff {
                self.show(file, source, done.text())?;
            } else {
                if let Err(why) = write::replace(&path, &bytes, &done) {
                    return self.refuse_ok(file, &why);
                }
                now = done.text();
                if !self.args.json {
                    say(&format!("formatted {}\n", v2_devtools_core::escape(file)))?;
                }
            }
            self.changed += 1;
            // The next file must see what this one no longer imports, or two
            // files could each count on the other to load a module.
            self.project.add(file, done.text().to_owned());
        }
        self.tell(file, now, &done);
        Ok(())
    }

    fn refuse_ok(&mut self, file: &str, why: &str) -> Result<(), String> {
        self.refuse(file, why);
        Ok(())
    }

    fn tell(&mut self, file: &str, text: &str, done: &Done) {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let about = About { root: &self.root, file, text, project: &self.project, style: self.style };
        report::said(&about, done, &mut self.problems);
    }

    /// The text of an editor. Standard output is the new text and nothing else.
    fn stdin(&mut self, file: &str, skipped: bool) -> Result<(), String> {
        let bytes = limited(std::io::stdin().lock())?;
        let source = utf8(&bytes)?;
        self.project.add(file, source.to_owned());
        let shows = self.args.check || self.args.diff || self.args.json;
        if skipped || files::is_made(file, source) {
            return if shows { Ok(()) } else { say(source) };
        }
        let done = self.format(file, source)?;
        if done.text() != source {
            self.changed += 1;
            self.show(file, source, done.text())?;
        }
        if !shows {
            return say(done.text());
        }
        self.tell(file, source, &done);
        Ok(())
    }

    /// The files that a path of the command line means.
    fn named(&mut self, tree: &Tree, cwd: &Path, word: &str) -> Vec<(String, bool)> {
        let path = cwd.join(word);
        let found = std::fs::symlink_metadata(&path).and_then(|found| Ok((found, path.canonicalize()?)));
        let Ok((found, full)) = found else {
            self.refuse(word, "there is no such file or folder");
            return Vec::new();
        };
        if found.is_symlink() {
            self.refuse(word, "it is a link: name the file or folder itself");
            return Vec::new();
        }
        let Some(inside) = files::relative(&self.root, &full) else {
            self.refuse(word, "it is outside the app: run the command in its folder");
            return Vec::new();
        };
        if found.is_dir() {
            return below(tree, &inside);
        }
        if !inside.ends_with(".py") {
            self.refuse(word, "it is not a .py file");
        } else if tree.ignored.contains(&inside) || !tree.files.contains(&inside) {
            self.skip(&inside, "Git ignores it, or it is in a folder that is not formatted");
        } else {
            return vec![(inside, true)];
        }
        Vec::new()
    }

    fn end(self) -> Result<u8, String> {
        let code = match (self.refused, self.changed) {
            (0, changed) if self.args.check && changed > 0 => WOULD_CHANGE,
            (0, _) => CLEAN,
            _ => FAILED,
        };
        if self.args.json {
            say(&format!("{}\n", report::json(self.problems)))?;
            return Ok(code);
        }
        // Standard output of `--stdin` and `--diff` is text for a program.
        let plain = self.args.stdin.is_none() && !self.args.diff;
        for one in &self.problems {
            if plain {
                say(&format!("{}\n", report::line(one)))?;
            } else if one.level == Level::Error {
                eprintln!("{}", report::line(one));
            }
        }
        if plain {
            let verb = if self.args.check { "would change" } else { "changed" };
            say(&format!("{} files {verb}, {} left as they are\n", self.changed, self.refused))?;
        }
        Ok(code)
    }
}

/// The files that may be changed below the folder `inside`.
fn below(tree: &Tree, inside: &str) -> Vec<(String, bool)> {
    let under = |file: &str| inside.is_empty() || file.strip_prefix(inside).is_some_and(|rest| rest.starts_with('/'));
    tree.files
        .iter()
        .filter(|file| under(file) && !tree.ignored.contains(*file))
        .map(|file| (file.clone(), false))
        .collect()
}

/// # Errors
/// The command cannot run at all.
pub fn run(args: &Args) -> Result<u8, String> {
    let cwd = std::env::current_dir().and_then(|cwd| cwd.canonicalize()).map_err(|error| error.to_string())?;
    let (root, marked) = files::app_root(&cwd);
    if !marked && args.paths.is_empty() && args.stdin.is_none() {
        return Err("there is no app here. Go to the folder with vector.toml, or name the files".to_owned());
    }
    let style = settings::load(&root)?;
    let tree = files::walk(&root)?;
    // Without the folder of an app, who uses a name is not known.
    let project = Project::read(&root, &tree.files, marked && tree.complete);
    let mut session = Session { args, root, style, project, problems: Vec::new(), changed: 0, refused: 0 };
    if let Some(name) = &args.stdin {
        // The file may not be saved yet, so only its folder is looked up.
        let path = cwd.join(name);
        let full = path.parent().and_then(|folder| folder.canonicalize().ok()).zip(path.file_name());
        let inside = full.and_then(|(folder, file)| files::relative(&session.root, &folder.join(file)));
        if inside.is_none() {
            session.project.complete = false;
        }
        let file = inside.unwrap_or_else(|| name.clone());
        let skipped = tree.ignored.contains(&file);
        session.stdin(&file, skipped)?;
        return session.end();
    }
    let mut targets = Vec::new();
    if args.paths.is_empty() {
        let here = files::relative(&session.root, &cwd).unwrap_or_default();
        targets = below(&tree, &here);
    }
    for word in &args.paths {
        targets.extend(session.named(&tree, &cwd, word));
    }
    targets.sort();
    targets.dedup_by(|a, b| a.0 == b.0);
    for (file, named) in targets {
        session.file(&file, named)?;
    }
    session.end()
}
