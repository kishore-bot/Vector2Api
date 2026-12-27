//! The shape of one `module.toml`, as the program keeps it. The generated
//! catalog (from `build.rs`) is a list of these.

/// How far a module is. Only `Trial` and `Ready` can be installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Planned,
    Trial,
    Ready,
}

impl State {
    pub fn word(self) -> &'static str {
        match self {
            State::Planned => "planned",
            State::Trial => "trial",
            State::Ready => "ready",
        }
    }
}

/// One module. `name` is set for an installable module, `part` for a piece
/// that is linked into a bigger module. Exactly one of them is set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Module {
    pub name: Option<&'static str>,
    pub part: Option<&'static str>,
    pub about: &'static str,
    pub state: State,
    /// Module names, or services such as `db.run/1`.
    pub needs: &'static [&'static str],
    pub gives: &'static [&'static str],
    /// Where the module lives under `modules/`, for example `connect/csv`.
    pub folder: &'static str,
    /// The words that `vector2 NAME` runs in an app, from its `[[commands]]`.
    pub commands: &'static [ModuleCommand],
    /// The programs that `vector2 NAME ARGS` starts, from its `[[programs]]`.
    pub programs: &'static [ModuleProgram],
}

/// One `[[programs]]` table: a word of the command line and the program it starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModuleProgram {
    pub name: &'static str,
    pub about: &'static str,
    /// The file name in the `bin` folder of the environment.
    pub program: &'static str,
}

/// One `[[commands]]` table: a word of the command line and the service that runs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModuleCommand {
    pub name: &'static str,
    pub about: &'static str,
    pub service: &'static str,
    /// The option that names the entry (`--database`), or None.
    pub entry: Option<&'static str>,
    /// The words that `vector2 dev` runs before each start.
    pub dev: &'static [&'static str],
    /// What the word needs, for the message that asks to install a module. None: `a module that gives it`.
    pub needs: Option<&'static str>,
}

impl Module {
    /// The name or the part, whichever is set.
    pub fn id(&self) -> &'static str {
        self.name.or(self.part).unwrap_or("")
    }
}
