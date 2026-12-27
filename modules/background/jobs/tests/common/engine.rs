//! The fake engine: `engine.works/1` gives the jobs of a test, and
//! `engine.work/1` holds every run until the test answers it.

use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use v2_abi::{Cell, OK, Value};
use v2_loader::{Completer, Doors, Owned, Switch, cell_answer};

/// What a job is to its class.
#[derive(Clone, Copy)]
pub enum Part {
    Job,
    Step(i64, &'static str),
    Undo,
}

/// One marked method, as Python declares it.
#[derive(Clone, Copy)]
pub struct Def {
    pub name: &'static str,
    pub retries: i64,
    pub concurrency: i64,
    pub parameters: &'static [&'static str],
    pub part: Part,
}

pub const fn job(name: &'static str, parameters: &'static [&'static str]) -> Def {
    Def { name, retries: 0, concurrency: 8, parameters, part: Part::Job }
}

/// One run that the module asked for and that waits for its answer.
pub struct Run {
    pub name: &'static str,
    pub id: String,
    pub input: serde_json::Value,
    done: Completer,
}

impl Run {
    pub fn answer(self, status: i64, body: &str) {
        let answer = vec![Owned::Int(status), Owned::Bytes(body.as_bytes().to_vec().into())];
        self.done.answer(cell_answer(OK, Owned::List(answer)));
    }

    pub fn ok(self) {
        self.answer(200, "null");
    }

    pub fn fail(self) {
        self.answer(500, r#"{"error":{"code":"Broken","message":"it broke"}}"#);
    }
}

pub struct FakeEngine {
    pub jobs: Vec<Def>,
    pub runs: Sender<Run>,
    /// The next run of this job keeps the thread of the module busy, as a
    /// worker that stops for a while does: its lease ends.
    pub stall: Arc<Mutex<Option<(&'static str, Duration)>>>,
}

fn words(list: &[&str]) -> String {
    list.iter().map(|word| format!("\"{word}\"")).collect::<Vec<_>>().join(",")
}

fn declared(number: usize, def: &Def) -> Owned {
    let option = |key: &str, value: Owned| Owned::List(vec![Owned::Text(key.into()), value]);
    let mut options = vec![
        option("retries", Owned::Int(def.retries)),
        option("deadline", Owned::Int(60)),
        option("concurrency", Owned::Int(def.concurrency)),
        option("priority", Owned::Int(0)),
        option("aliases", Owned::List(Vec::new())),
        option("timezone", Owned::Text("UTC".into())),
    ];
    match def.part {
        Part::Job => {}
        Part::Step(index, undo) => {
            options.push(option("part", Owned::Text("step".into())));
            options.push(option("step", Owned::Int(index)));
            options.push(option("undo", Owned::Text(undo.into())));
        }
        Part::Undo => options.push(option("part", Owned::Text("undo".into()))),
    }
    let properties = def.parameters.iter().map(|one| format!("\"{one}\":{{}}")).collect::<Vec<_>>().join(",");
    let schema = format!("{{\"properties\":{{{properties}}},\"required\":[{}]}}", words(def.parameters));
    Owned::List(vec![
        Owned::Int(i64::try_from(number).expect("few")),
        Owned::Text(def.name.into()),
        Owned::List(options),
        Owned::Text(schema),
        Owned::Text(String::new()),
        Owned::Bool(false),
    ])
}

impl Doors for FakeEngine {
    fn start(&self, _asker: &str, service: &'static str, args: &Cell<'_>, _switch: &Arc<Switch>, done: Completer) {
        if service == "engine.works/1" {
            let jobs = self.jobs.iter().enumerate().map(|(number, def)| declared(number, def)).collect();
            return done.answer(cell_answer(OK, Owned::List(jobs)));
        }
        // `engine.work/1`: [number, tenant, user, permissions, input, seconds, id, limited]
        let Value::List(cells) = args.get() else { panic!("no list") };
        let (Value::Int(number), Value::Bytes(input), Value::Text(id)) = (cells[0].get(), cells[4].get(), cells[6].get())
        else {
            panic!("another form of engine.work");
        };
        let name = self.jobs[usize::try_from(number).expect("small")].name;
        let stalled = self.stall.lock().expect("lock").take_if(|(stalled, _)| *stalled == name);
        if let Some((_, pause)) = stalled {
            std::thread::sleep(pause);
        }
        let input = serde_json::from_slice(input).expect("JSON");
        // The test may have ended.
        let _ = self.runs.send(Run { name, id: id.to_owned(), input, done });
    }
}
