//! The tool `advise`: one run of `vector2 advise` of the app's own Python. This
//! server never says yes for the developer: without one it tells the agent to ask.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

const MOST_TIME: Duration = Duration::from_secs(120);
const MOST_OUT: u64 = 1 << 20;

/// `vector2` beside this program, which `vector2 context` starts from the `.venv`,
/// else the one in the `.venv` of the project.
fn program(root: &Path) -> Option<PathBuf> {
    let name = if cfg!(windows) { "vector2.exe" } else { "vector2" };
    let beside = std::env::current_exe().ok().and_then(|own| Some(own.parent()?.join(name)));
    let own = root.join(".venv").join(if cfg!(windows) { "Scripts" } else { "bin" }).join(name);
    beside.into_iter().chain([own]).find(|path| path.is_file())
}

pub fn ask(root: &Path, question: &str) -> Result<String, String> {
    let program = program(root).ok_or("there is no vector2 in .venv. Run: vector2 install context, in the folder of the app")?;
    let mut command = Command::new(program);
    command.args(["advise", "--json"]).current_dir(root);
    if !question.is_empty() {
        command.args(["--ask", question]);
    }
    let out = run(command, MOST_TIME)?;
    let last = out.lines().rev().find(|line| line.starts_with('{'));
    let answer = last.and_then(|line| serde_json::from_str::<Value>(line).ok());
    told(&answer.ok_or("vector2 advise gave no answer. Run it in a terminal to see why")?)
}

fn run(mut command: Command, time: Duration) -> Result<String, String> {
    let failed = |error| format!("vector2 advise cannot be started: {error}");
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(failed)?;
    let out = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut text = Vec::new();
        // What cannot be read is a missing answer, which is told.
        let _ = out.map(|out| out.take(MOST_OUT).read_to_end(&mut text));
        String::from_utf8_lossy(&text).into_owned()
    });
    let end = Instant::now() + time;
    while child.try_wait().map_err(failed)?.is_none() {
        if Instant::now() > end {
            let _ = child.kill();
            let _ = child.wait();
            return Err("vector2 advise took too long".into());
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    reader.join().map_err(|_| "vector2 advise cannot be read".into())
}

fn told(answer: &Value) -> Result<String, String> {
    if let Some(notice) = answer["status"]["notice"].as_str() {
        return Err(format!("{notice}\nOnly the developer may allow it, with: vector2 advise --allow. Ask them; do not run it yourself."));
    }
    if let Some(error) = answer["error"].as_str() {
        return Err(error.to_owned());
    }
    let words = |value: &Value| -> Vec<String> { value.as_array().into_iter().flatten().filter_map(|one| Some(one.as_str()?.to_owned())).collect() };
    let mut out: Vec<String> = ["answer", "summary"].iter().filter_map(|key| answer[*key].as_str()).filter(|text| !text.is_empty()).map(str::to_owned).collect();
    for one in answer["problems"].as_array().into_iter().flatten() {
        let Some(why) = one["why"].as_str().filter(|why| !why.is_empty()) else { continue };
        let problem = &one["problem"];
        let at = problem["at"]["file"].as_str().map_or_else(String::new, |file| format!(" {file}:{}", problem["at"]["line"]));
        out.push(format!("{}{at}: {why}", problem["code"].as_str().unwrap_or_default()));
        out.extend(words(&one["ideas"]).iter().map(|idea| format!("  - {idea}")));
    }
    out.extend(words(&answer["ideas"]).iter().map(|idea| format!("idea: {idea}")));
    if out.is_empty() {
        out.push("The AI said nothing. The tool `problems` has the words of the engine.".into());
        out.extend(words(&answer["notes"]));
    }
    out.push("These are ideas of a model: check them with `vector2 check` before you trust them.".into());
    Ok(out.join("\n"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::told;

    #[test]
    fn an_agent_cannot_say_yes_for_the_developer() {
        let waits = json!({"status": {"notice": "To x go: routes."}, "problems": []});
        let said = told(&waits).unwrap_err();
        assert!(said.contains("Ask them; do not run it yourself"), "{said}");
    }

    #[test]
    fn the_answer_is_short_and_says_that_it_is_a_model() {
        let answer = json!({"status": {}, "summary": "s", "ideas": ["app"], "problems": [
            {"problem": {"code": "cost.public", "at": {"file": "app.py", "line": 3}}, "why": "w", "ideas": ["i"]},
            {"problem": {"code": "x"}, "why": "", "ideas": []}]});
        assert_eq!(told(&answer).unwrap().lines().take(4).collect::<Vec<_>>(), ["s", "cost.public app.py:3: w", "  - i", "idea: app"]);
        assert_eq!(told(&json!({"error": "no AI is connected"})).unwrap_err(), "no AI is connected");
    }
}
