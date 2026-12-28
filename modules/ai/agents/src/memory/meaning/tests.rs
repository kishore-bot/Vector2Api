//! The choice of the notes, and the time that comparing 1,000 of them takes.

use std::time::Instant;

use super::*;

fn bytes(values: &[f32]) -> Vec<u8> {
    values.iter().flat_map(|value| value.to_le_bytes()).collect()
}

fn note(id: &str, model: &str, vector: &[f32]) -> Vectored {
    let note = Note { id: id.into(), text: id.into(), made: 0, expires: 0 };
    Vectored { note, vector: bytes(vector), model: model.into() }
}

fn ids(notes: &[Note]) -> Vec<&str> {
    notes.iter().map(|one| one.id.as_str()).collect()
}

#[test]
fn the_closest_come_first_and_the_newest_fill_the_rest() {
    let all = || {
        vec![
            note("newest", "m", &[0.0, 1.0]),
            note("new", "m", &[0.1, 1.0]),
            note("other-model", "n", &[1.0, 0.0]),
            note("close", "m", &[1.0, 0.1]),
            note("closest", "m", &[1.0, 0.0]),
            note("no-vector", "", &[]),
        ]
    };
    let asked = bytes(&[1.0, 0.0]);
    assert_eq!(ids(&pick(all(), &asked, "m", 1)), ["closest"]);
    // A vector of another model is never compared.
    assert_eq!(ids(&pick(all(), &asked, "m", 4)), ["closest", "close", "new", "newest"]);
    assert_eq!(pick(all(), &asked, "m", 50).len(), 6);
    // Another size of the same model is not compared either.
    assert_eq!(ids(&pick(all(), &bytes(&[1.0, 0.0, 0.0]), "m", 1)), ["newest"]);
}

#[test]
fn one_call_holds_the_question_and_what_fits() {
    let embedder = Embedder { profile: String::new(), model: "m".into(), most_input: 200 };
    let notes = vec![note("a", "m", &[1.0]), note("b", "n", &[1.0]), note(&"x".repeat(200), "", &[])];
    let question = "é".repeat(200);
    let (texts, places) = call_of(&question, &notes, &embedder);
    assert!(texts[0].len() <= 132 && texts.len() == 1, "{texts:?}");
    assert!(places.is_empty());
    let (texts, places) = call_of("why", &notes, &embedder);
    assert_eq!((texts.clone(), places), (vec!["why", "b"], vec![1]));
}

/// `cargo test -p v2-agents --release measure -- --ignored --nocapture`
#[test]
#[ignore = "a measurement"]
fn measure_the_comparison_of_a_full_memory() {
    let vector: Vec<f32> = (0..1024).map(|at| (at as f32).sin()).collect();
    let notes: Vec<Vectored> = (0..1000).map(|at| note(&at.to_string(), "m", &vector)).collect();
    let asked = bytes(&vector);
    let mut best = std::time::Duration::MAX;
    for _ in 0..20 {
        let given = notes.clone();
        let began = Instant::now();
        let chosen = pick(given, &asked, "m", 20);
        best = best.min(began.elapsed());
        assert_eq!(chosen.len(), 20);
    }
    println!("1,000 notes of 1,024 numbers: {best:?}");
}
