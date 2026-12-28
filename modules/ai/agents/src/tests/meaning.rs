//! Recall by meaning in the loop: which notes a run is given, what reaches the
//! embedding model, and that a note outlives a model that is down.

use super::{World, agent, ann, answer, block_on, who};
use crate::declare::Agent;
use crate::memory::book::Notes;
use crate::memory::meaning::Embedder;
use crate::memory::{self, Limits};
use crate::who::Who;

const LIMITS: Limits = Limits { notes: 100, days: 90 };

fn world(says: usize) -> World {
    let mut world = World::new((0..says).map(|_| answer("ok")));
    world.fake.embedder = Some(Embedder { profile: String::new(), model: "m".into(), most_input: 8192 });
    world
}

fn keep(world: &World, who: &Who, text: &str) {
    let made = block_on(memory::remember(&world.book, &world.fake, who, LIMITS, text, 0)).expect("stored");
    made.expect("accepted");
}

/// The message with the notes of the model call `at`.
fn given(world: &World, at: usize, recall: i64, question: &str) -> String {
    let mut remembering = Agent { memory: recall, by_meaning: true, ..agent() };
    remembering.tools.push(memory::tool(false, false));
    block_on(world.run().start(&ann(), &remembering, question, "t1")).expect("a run");
    format!("{:?}", world.fake.asked.borrow()[at])
}

#[test]
fn the_closest_note_is_given_and_not_only_the_newest() {
    let world = world(1);
    keep(&world, &ann(), "drinks green tea");
    keep(&world, &ann(), "has a red bike");
    keep(&world, &ann(), "hates coffee");
    keep(&world, &who("acme", "bob", &[]), "bob drinks tea too");
    keep(&world, &who("globex", "ann", &[]), "other tea");
    let said = given(&world, 0, 1, "Which tea do I like?");
    assert!(said.contains("green tea") && !said.contains("bike") && !said.contains("coffee"), "{said}");
    assert!(!said.contains("bob") && !said.contains("other tea"), "{said}");
    // Each note was embedded when stored, so the run embeds the question only.
    assert_eq!(world.fake.embedded.borrow().last().expect("a call"), &["Which tea do I like?"]);
}

#[test]
fn a_provider_that_is_down_loses_no_note_and_stops_no_run() {
    let world = world(2);
    world.fake.down.set(true);
    keep(&world, &ann(), "drinks green tea");
    keep(&world, &ann(), "has a red bike");
    let newest = given(&world, 0, 1, "Which tea do I like?");
    assert!(newest.contains("bike") && !newest.contains("green tea"), "{newest}");
    world.fake.down.set(false);
    let closest = given(&world, 1, 1, "Which tea do I like?");
    assert!(closest.contains("green tea"), "{closest}");
    // The two notes went with the question in one call.
    assert_eq!(world.fake.embedded.borrow().as_slice().len(), 1);
    assert_eq!(world.fake.embedded.borrow()[0].len(), 3);
}

#[test]
fn another_model_embeds_again_and_a_forgotten_note_takes_its_vector() {
    let mut world = world(1);
    keep(&world, &ann(), "drinks green tea");
    world.fake.embedder = Some(Embedder { profile: String::new(), model: "n".into(), most_input: 8192 });
    given(&world, 0, 1, "tea?");
    assert_eq!(world.fake.embedded.borrow().last().expect("a call"), &["tea?", "drinks green tea"]);
    let stored = block_on(world.book.vectored("acme", "ann", 9)).expect("notes");
    assert!(stored[0].model == "n" && !stored[0].vector.is_empty());
    block_on(world.book.forget_notes("acme", "ann")).expect("gone");
    assert!(block_on(world.book.vectored("acme", "ann", 9)).expect("notes").is_empty());
}

#[test]
fn a_secret_is_refused_before_the_provider_and_no_notes_cost_no_call() {
    let world = world(1);
    let refused = block_on(memory::remember(&world.book, &world.fake, &ann(), LIMITS, "password: hunter2", 0));
    assert!(refused.expect("no fault").is_err());
    given(&world, 0, 5, "tea?");
    assert!(world.fake.embedded.borrow().is_empty());
}

#[test]
fn without_an_agent_by_meaning_no_note_is_embedded() {
    let world = World::new([]);
    keep(&world, &ann(), "drinks green tea");
    assert!(world.fake.embedded.borrow().is_empty());
}
