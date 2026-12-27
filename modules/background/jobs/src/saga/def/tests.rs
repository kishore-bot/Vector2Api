//! What makes a saga, and what is refused at the start.

use super::{Part, sagas};
use crate::registry::Job;

fn job(name: &str, part: Part, required: &[&str]) -> Job {
    let names: Vec<String> = required.iter().map(|&name| name.to_owned()).collect();
    Job {
        number: 0,
        name: name.into(),
        retries: 2,
        deadline: 30,
        concurrency: 1,
        priority: 0,
        allow: None,
        aliases: Vec::new(),
        schedule: None,
        required: names.clone(),
        parameters: names,
        part,
    }
}

fn step(index: usize, undo: Option<&str>) -> Part {
    Part::Step { index, undo: undo.map(str::to_owned) }
}

#[test]
fn the_steps_come_in_their_order_with_their_shape() {
    let jobs = [
        job("Pay.send", step(1, None), &["order", "take"]),
        job("Pay.take", step(0, Some("back")), &["order"]),
        job("Pay.back", Part::Undo, &["order", "take"]),
    ];
    let made = sagas(&jobs).expect("good");
    assert_eq!(made["Pay"].shape, "take<back send<-");
    assert_eq!(made["Pay"].steps[0].undo.as_deref(), Some("Pay.back"));
}

#[test]
fn wrong_sagas_are_refused() {
    let lost_undo = [job("Pay.take", step(0, None), &[]), job("Pay.back", Part::Undo, &[])];
    assert!(sagas(&lost_undo).is_err());
    assert!(sagas(&[job("Pay.take", step(0, Some("gone")), &[])]).is_err());
    let later_answer = [job("Pay.take", step(0, None), &["order"]), job("Pay.send", step(1, None), &["mail"])];
    assert!(sagas(&later_answer).is_err(), "mail is no input and no earlier step");
}
