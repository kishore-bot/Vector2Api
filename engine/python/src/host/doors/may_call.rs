//! `engine.may_call/1`: whether the caller of a handle may call a route, as far
//! as that is known without input: the login, `allow=` and the age of the login.
//! A module asks it before it reads a message of a protocol. It takes the
//! arguments of `engine.call/1`, does not read the input, and runs nothing.
//! The answer is NULL, or the `[status, body]` that `engine.call/1` would give.

use v2_abi::{Cell, FAILED, OK};
use v2_loader::{Completer, Owned, cell_answer, failure};

use super::Engine;
use super::call::{Stop, answer_of};

impl Engine {
    pub(super) fn may_call(&self, args: &Cell<'_>, done: Completer) {
        let Some(app) = self.app() else {
            return done.answer(failure(FAILED, "unavailable", "the app is not running"));
        };
        let target = match self.target(args) {
            Ok(target) => target,
            Err(Stop::Call(answer)) => return done.answer(answer),
            Err(Stop::App(response)) => return done.answer(answer_of(&app, response)),
        };
        match app.may_call(target.index, target.identity()) {
            Ok(()) => done.answer(cell_answer(OK, Owned::Null)),
            Err(response) => done.answer(answer_of(&app, response)),
        }
    }
}
