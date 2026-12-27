//! While a test client runs the app, nothing that changes something leaves the
//! computer. The modules `mail`, `http` and `notify` keep what they would send;
//! this stops every other module. A read (GET, HEAD) still goes, so that the keys
//! of a sign-in can be read at the start, and so does a call to this computer.

use http::Method;

use crate::error::{Error, Kind};
use crate::request::Request;
use crate::target::{Target, is_loopback_name};

pub(crate) fn check(request: &Request, target: &Target) -> Result<(), Error> {
    if allowed(request.method(), &target.host) {
        return Ok(());
    }
    Err(Error::new(Kind::Refused, "a test sends nothing out: this call would leave the computer"))
}

fn allowed(method: &Method, host: &str) -> bool {
    matches!(*method, Method::GET | Method::HEAD) || is_loopback_name(host)
}

#[cfg(test)]
mod tests {
    use http::Method;

    use super::allowed;

    #[test]
    fn a_test_reads_and_calls_this_computer_and_changes_nothing_far_away() {
        assert!(allowed(&Method::GET, "keys.example.com"));
        assert!(allowed(&Method::POST, "127.0.0.1") && allowed(&Method::DELETE, "localhost"));
        for method in [Method::POST, Method::PUT, Method::PATCH, Method::DELETE] {
            assert!(!allowed(&method, "api.example.com"), "{method}");
        }
    }
}
