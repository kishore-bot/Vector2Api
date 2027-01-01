//! The steps of a build, in order.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::about::About;
use crate::app_files::{self, AppFiles};
use crate::archive::{self, Entry};
use crate::args::Args;
use crate::environment::{self, Environment, TOOLS};
use crate::platform::{NAMES, Platform};
use crate::project::Project;
use crate::report::Report;
use crate::settings::{self, Settings};
use crate::stage::packages::{self, Outcome};
use crate::stage::{Stage, bytecode, python, remove, trim};
use crate::trial::{self, Trial};
use crate::{scripts, service, tools};

/// What is known before anything is fetched.
struct Plan<'a> {
    args: &'a Args,
    folder: PathBuf,
    environment: Environment,
    project: Project,
    settings: Settings,
    platform: Platform,
    modules: BTreeSet<String>,
    app: AppFiles,
}

/// Makes the package and says what it did.
///
/// # Errors
/// The first thing that is wrong, and what to do about it. Nothing is left behind.
pub fn package(args: &Args) -> Result<Report, String> {
    let plan = plan(args)?;
    let temp = tempfile::Builder::new().prefix("vector2-build-").tempdir().map_err(|error| format!("cannot make a temporary folder: {error}"))?;
    let (stage, outcome) = put_together(&plan, temp.path())?;
    finish(&plan, &stage, outcome, temp.path())
}

impl Plan<'_> {
    fn dev(&self) -> bool {
        self.args.flavor == "dev"
    }

    /// Whether the package runs on this computer.
    fn runs_here(&self) -> bool {
        Platform::here() == Some(self.platform)
    }

    fn step(&self, text: &str) {
        if !self.args.json {
            eprintln!("{text}...");
        }
    }

    /// The name of the package, and of the folder in it.
    fn names(&self) -> (String, String) {
        let Project { name, version, .. } = &self.project;
        let file = format!("{name}-{version}-{}-{}{}", self.args.flavor, self.platform.name(), self.platform.ending());
        (file, format!("{name}-{version}"))
    }

    /// The key file of the flavor on this computer.
    fn key(&self) -> Option<PathBuf> {
        let given = std::env::var_os("VECTOR_KEY_FILE").filter(|path| !path.is_empty()).map(PathBuf::from);
        let own = self.folder.join(format!(".vector/keys/{}.key", self.args.flavor));
        given.map(|path| self.folder.join(path)).or_else(|| own.is_file().then_some(own))
    }

    /// `vector2 check` with the Python that `command` starts.
    fn check(&self, mut command: Command, at: &Path, what: &str) -> Result<(), String> {
        command.args(["-m", "vector2", "check", "--flavor", &self.args.flavor]).current_dir(at);
        tools::output(&mut command).map(drop).map_err(|why| format!("vector2 check --flavor {} {what}:\n{why}", self.args.flavor))
    }
}

fn plan(args: &Args) -> Result<Plan<'_>, String> {
    let folder = std::env::current_dir().map_err(|error| format!("cannot read this folder: {error}"))?;
    let project = Project::read(&folder)?;
    let settings = Settings::read(&folder, &args.flavor)?;
    let platform = match (args.platform, &settings.build.platform) {
        (Some(platform), _) => platform,
        (None, Some(name)) => Platform::parse(name).map_err(|why| format!("vector.toml [build]: {why}"))?,
        (None, None) => Platform::here().ok_or_else(|| format!("there are no wheels of vector2api for this computer yet. Name the server: --platform {NAMES}"))?,
    };
    let dev = args.flavor == "dev";
    if !dev {
        settings.refuse_paths(&folder, &project.name, &args.flavor, platform)?;
    }
    let app = app_files::read(&folder, &settings.build.leave_out, !dev)?;
    let environment = Environment::read()?;
    let modules = environment::with_needed(&environment.package, &settings.modules)?;
    let plan = Plan { args, folder, environment, project, settings, platform, modules, app };
    plan.step(&format!("checking the app for {}", args.flavor));
    plan.check(Command::new(&plan.environment.python), &plan.folder, "found something to repair first")?;
    Ok(plan)
}

/// Fills the folder that becomes the package.
fn put_together(plan: &Plan, temp: &Path) -> Result<(Stage, Outcome), String> {
    let Plan { environment, project, settings, platform, .. } = plan;
    let (file, top) = plan.names();
    let flavor = plan.args.flavor.as_str();
    let mut stage = Stage::new(temp.join("stage").join(&top))?;
    plan.step(&format!("fetching Python {} for {}", environment.version, platform.name()));
    python::add(&mut stage, temp, *platform, &environment.version)?;
    plan.step("putting in the engine, the modules and the libraries");
    let asked = packages::Asked {
        folder: &plan.folder,
        project,
        environment,
        platform: *platform,
        modules: &plan.modules,
        uvloop: settings.uvloop,
        dev: plan.dev(),
    };
    let outcome = packages::add(&stage, temp, &asked)?;
    trim::caches(&stage)?;
    let library = platform.library(environment.short());
    if !plan.dev() {
        trim::python(&stage, *platform, environment.short())?;
        trim::packages(&stage, &format!("{library}/site-packages"))?;
    }
    stage.app(&plan.app)?;
    let config = stage.at("app").join(v2_config::FILE);
    if let Ok(source) = fs::read_to_string(&config)
        && let Some(own) = settings::config_of(&source, flavor)?
    {
        fs::write(&config, own).map_err(|error| format!("cannot write vector.toml: {error}"))?;
    }
    let secrets = stage.at("app").join(v2_config::SECRETS_FILE);
    if let Ok(sealed) = fs::read_to_string(&secrets) {
        match settings::secrets_of(&sealed, flavor)? {
            Some(own) => fs::write(&secrets, own).map_err(|error| format!("cannot write secrets.toml: {error}"))?,
            None => remove(&secrets)?,
        }
    }
    let (name, version) = (&project.name, &project.version);
    match platform {
        Platform::Linux => {
            stage.write(&format!("bin/{name}"), scripts::shell(name, version, flavor).as_bytes())?;
            stage.write("python/bin/vector2", scripts::BESIDE.as_bytes())?;
            if !plan.dev() {
                stage.write(&format!("{name}.service"), service::text(settings, name, version, flavor).as_bytes())?;
            }
        }
        Platform::Windows => stage.write(&format!("bin/{name}.cmd"), scripts::batch(name, version, flavor).as_bytes())?,
    }
    let start = scripts::start(settings, name, version, flavor, *platform, &file, outcome.glibc.as_deref());
    stage.write("START.txt", start.as_bytes())?;
    for (_, path) in service::own_folders(settings) {
        let rel = format!("app/{path}");
        fs::create_dir_all(stage.at(&rel)).map_err(|error| format!("cannot make {rel}: {error}"))?;
        stage.empty.insert(rel);
    }
    if !plan.dev() {
        plan.step("translating the Python files");
        let own = stage.at("python/bin").join(format!("python{}", environment.short()));
        let by = match (plan.runs_here(), platform) {
            (true, Platform::Linux) => own,
            (true, Platform::Windows) => stage.at(platform.python()),
            (false, _) => environment.python.clone(),
        };
        bytecode::make(&stage, &by, &library)?;
    }
    Ok((stage, outcome))
}

/// Packs the folder, tries the package, and gives it its name last.
fn finish(plan: &Plan, stage: &Stage, outcome: Outcome, temp: &Path) -> Result<Report, String> {
    let (file, top) = plan.names();
    let Plan { project, environment, platform, .. } = plan;
    let modules: Vec<String> = plan.modules.iter().filter(|name| plan.dev() || !TOOLS.contains(&name.as_str())).cloned().collect();
    let about = About {
        name: &project.name,
        version: &project.version,
        flavor: &plan.args.flavor,
        platform: platform.name(),
        python: &environment.version,
        modules: &modules,
        packages: &outcome.packages,
        glibc: outcome.glibc.as_deref(),
    };
    stage.write("sbom.json", about.sbom().as_bytes())?;
    stage.write("about.json", about.about(&archive::content(stage)?).as_bytes())?;
    // From here on nothing new goes in, whatever the check and the trial write.
    let content = archive::content(stage)?;
    if plan.runs_here() {
        plan.step("checking the package");
        stage.link()?;
        let mut python = tools::python(&stage.at(platform.python()));
        python.args(["-I", "-B"]);
        if let Some(key) = plan.key() {
            python.env("VECTOR_KEY_FILE", key);
        }
        plan.check(python, &stage.at("app"), "works here and not in the package, so something is missing in it")?;
    }
    plan.step("packing");
    let out = plan.folder.join(&plan.args.out);
    fs::create_dir_all(&out).map_err(|error| format!("cannot make {}: {error}", out.display()))?;
    let part = Part(out.join(format!(".{file}.part")));
    archive::write(&content, &top, &part.0, *platform, !plan.dev())?;
    let trial = try_out(plan, stage, temp);
    let sha256 = archive::sha256(&part.0)?;
    let to = out.join(&file);
    fs::rename(&part.0, &to).map_err(|error| format!("cannot write {}: {error}", to.display()))?;
    let content_bytes = content.values().map(|entry| if let Entry::File { size, .. } = entry { *size } else { 0 }).sum();
    let unused = environment.installed().difference(&plan.modules).count();
    Ok(Report {
        name: project.name.clone(),
        version: project.version.clone(),
        flavor: plan.args.flavor.clone(),
        platform: platform.name(),
        python: environment.version.clone(),
        unused,
        libraries: outcome
            .packages
            .iter()
            .filter(|one| !one.name.starts_with("vector2api") && !outcome.unproven.contains(&one.name))
            .map(|one| format!("{} {}", one.name, one.version)).collect(),
        left: plan.app.left.clone(),
        left_words: left_words(plan, &modules),
        notes: notes(plan, &outcome),
        modules,
        trial,
        file: plan.args.out.join(&file).display().to_string(),
        bytes: archive::size(&to),
        content_bytes,
        sha256,
    })
}

/// The package before it has its name. It goes away when the build stops.
struct Part(PathBuf);

impl Drop for Part {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn try_out(plan: &Plan, stage: &Stage, temp: &Path) -> Trial {
    let here = Platform::here().map_or("of another kind", Platform::name);
    if !plan.runs_here() {
        return Trial::Skipped(format!("this computer is {here}. Check it on the server: see START.txt in the package"));
    }
    let flavor = plan.args.flavor.as_str();
    // The build must not reach what belongs to the real app.
    if let Some(part) = plan.settings.talks() {
        return Trial::Skipped(format!("{part} would reach the servers of {flavor}. The package was checked, not started"));
    }
    if plan.settings.sealed && !plan.dev() {
        return Trial::Skipped(format!("the secrets of {flavor} are not opened for a trial. The package was checked, not started"));
    }
    plan.step("starting the package");
    let key = plan.key().filter(|_| plan.dev());
    let python = stage.at(plan.platform.python());
    trial::start(stage, &plan.settings, flavor, &python, temp, key.as_deref()).unwrap_or_else(Trial::Failed)
}

fn left_words(plan: &Plan, modules: &[String]) -> Vec<String> {
    let mut words: Vec<String> = match plan.dev() {
        true => vec![".venv, caches, keys".into()],
        false => vec!["tests, type files, tkinter, idlelib, pip".into()],
    };
    if plan.platform == Platform::Linux && !plan.settings.uvloop {
        words.push("uvloop".into());
    }
    words.extend(plan.modules.iter().filter(|name| !modules.contains(name)).map(|name| format!("the tool {name}")));
    words.extend(plan.settings.build.leave_out.iter().filter(|name| !plan.app.unknown.contains(name)).cloned());
    words
}

fn notes(plan: &Plan, outcome: &Outcome) -> Vec<String> {
    let mut notes = Vec::new();
    if !outcome.unproven.is_empty() {
        notes.push(format!("taken from wheels/, where nobody says a hash: {}", outcome.unproven.join(", ")));
    }
    if let Some(needs) = &outcome.glibc {
        notes.push(format!("the server needs {needs}"));
    }
    if !outcome.skipped.is_empty() {
        notes.push(format!("not in, because requirements.lock has no hash for them: {}", outcome.skipped.join(", ")));
    }
    for name in &plan.app.unknown {
        notes.push(format!("[build] leave_out names {name}, which is not there"));
    }
    if plan.settings.files.is_some() && !plan.dev() {
        notes.push("local storage lies in the folder of each version. The service file keeps it in /var/lib; without the service use another kind of [storage]".into());
    }
    notes
}
