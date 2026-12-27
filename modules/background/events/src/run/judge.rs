//! What the answer of `engine.work/1` means for a delivery, by the rules of the
//! jobs: what is no fault of the listener costs no try.

use v2_sdk::Error;

use crate::ids;
use crate::run::end::End;

const MOST_TEXT: usize = 300;
/// Runs that ran and cost no try, before they count.
const FREE: i64 = 20;
/// What a run answers when the database or the service behind the app is down.
const DOWN: [&str; 3] = ["E_UNAVAILABLE", "E_POOL_TIMEOUT", "E_DATABASE_DOWN"];

/// The counters of a claimed delivery, and the pauses of the settings.
#[derive(Clone, Copy)]
pub(crate) struct Tried {
    pub(crate) attempt: i64,
    pub(crate) tries: i64,
    pub(crate) left: i64,
    pub(crate) retry_base: i64,
    pub(crate) retry_max: i64,
}

/// The pause before try number `used + 1`: it doubles, with a random part.
pub(crate) fn pause(base: i64, most: i64, used: i64) -> i64 {
    let grown = base.saturating_mul(1_i64 << used.clamp(0, 30)).min(most);
    (grown - (grown as f64 * ids::fraction() / 4.0) as i64).max(1)
}

fn cut(text: &str) -> String {
    text.chars().filter(|c| *c != '\0').take(MOST_TEXT).collect()
}

/// The code and text of `{"error":{"code","message"}}` or of
/// `application/problem+json`.
fn said(body: &[u8]) -> (String, String) {
    let body: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
    let error = body.get("error").unwrap_or(&body);
    let text = |key: &str| error.get(key).and_then(|value| value.as_str());
    let code = text("code").unwrap_or("Error");
    (cut(code), cut(text("message").or_else(|| text("detail")).unwrap_or_default()))
}

fn failed(tried: Tried, class: String, text: String) -> End {
    if tried.left > 0 {
        let after = pause(tried.retry_base, tried.retry_max, tried.tries - tried.left - 1);
        End::Again { after, back: false, unran: false, class, text }
    } else {
        End::Dead { class, text }
    }
}

/// Back into the queue without a try, while there are free runs left.
fn given_back(tried: Tried, class: String, text: String) -> End {
    // Claims that cost no try, this one among them.
    if tried.attempt - (tried.tries - tried.left) >= FREE {
        return failed(tried, class, text);
    }
    End::Again { after: tried.retry_base, back: true, unran: false, class, text }
}

pub(crate) fn judge(result: Result<(i64, Vec<u8>), Error>, tried: Tried) -> End {
    let error = match result {
        Ok((200..=299, _)) => return End::Done,
        Ok((status, body)) => {
            let (class, text) = said(&body);
            if status == 503 && DOWN.contains(&class.as_str()) {
                return given_back(tried, class, text);
            }
            return failed(tried, class, text);
        }
        Err(error) => error,
    };
    match error.code() {
        "timeout" => failed(tried, "DeadlineExceeded".into(), "the try took longer than its deadline".into()),
        // The app is stopping, or the method cancelled itself.
        "E_CANCELLED" | "cancelled" => given_back(tried, "Cancelled".into(), "the run was cancelled".into()),
        // No seat, the app stops, or the roles cannot be read: nothing ran.
        "E_UNAVAILABLE" | "unavailable" | "no_answer" | "E_ROLES_UNREAD" => End::Again {
            after: tried.retry_base,
            back: true,
            unran: true,
            class: error.code().to_owned(),
            text: String::new(),
        },
        // The event no longer fits its type. It never gets better.
        "E_VALIDATION" => End::Dead { class: "EventChanged".into(), text: cut(error.message()) },
        "E_FORBIDDEN" | "E_NOT_FOUND" => End::Dead { class: cut(error.code()), text: cut(error.message()) },
        code => failed(tried, cut(code), "the engine could not run the listener".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tried(attempt: i64, left: i64) -> Tried {
        Tried { attempt, tries: 3, left, retry_base: 1, retry_max: 300 }
    }

    fn refused(code: &str) -> Result<(i64, Vec<u8>), Error> {
        Err(Error::refused(code, "no"))
    }

    #[test]
    fn a_failure_is_tried_again_and_then_dead() {
        let body = br#"{"error":{"code":"E_CONFLICT","message":"no"}}"#.to_vec();
        let again = judge(Ok((409, body.clone())), tried(1, 2));
        assert!(matches!(again, End::Again { back: false, class, .. } if class == "E_CONFLICT"));
        assert!(matches!(judge(Ok((409, body)), tried(3, 0)), End::Dead { .. }));
        assert!(matches!(judge(Ok((204, Vec::new())), tried(1, 2)), End::Done));
    }

    #[test]
    fn an_event_that_no_longer_fits_is_dead_at_once() {
        let dead = judge(refused("E_VALIDATION"), tried(1, 2));
        assert!(matches!(dead, End::Dead { class, .. } if class == "EventChanged"));
    }

    #[test]
    fn a_stop_and_a_full_house_cost_no_try() {
        let stopped = judge(refused("E_CANCELLED"), tried(1, 0));
        assert!(matches!(stopped, End::Again { back: true, unran: false, .. }));
        let full = judge(refused("E_UNAVAILABLE"), tried(1, 0));
        assert!(matches!(full, End::Again { back: true, unran: true, .. }));
        // After the free runs a stop counts.
        assert!(matches!(judge(refused("E_CANCELLED"), tried(23, 0)), End::Dead { .. }));
    }

    #[test]
    fn a_pause_grows_to_its_limit() {
        assert_eq!(pause(1, 300, 0), 1);
        assert!((6..=8).contains(&pause(1, 300, 3)));
        assert!((225..=300).contains(&pause(1, 300, 60)));
    }
}
