//! The results of tools are made to fit into what is left of the input of one model
//! call. Only what is sent is cut; the stored run keeps every result whole.

use std::borrow::Cow;

use crate::quote;

/// The least that is left of one result.
const REST: usize = 512;

/// The input of the chat model of an agent's profile, from `ai.input/1`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Input {
    /// The `max_input` of the profile.
    pub(crate) most: usize,
    /// The gateway hides addresses and numbers, which can make a text longer.
    pub(crate) redacts: bool,
}

impl Input {
    /// With redaction a tenth is left for what grows.
    pub(crate) fn room(self) -> usize {
        if self.redacts { self.most - self.most / 10 } else { self.most }
    }
}

/// The texts of the results, oldest first, in `room` bytes as the gateway counts
/// them (each text and 16). The newest stay as long as possible. What cannot fit
/// is given whole, and the gateway refuses the call.
pub(crate) fn results<'a>(texts: &[&'a str], room: usize, redacts: bool) -> Vec<Cow<'a, str>> {
    let whole = || texts.iter().map(|text| Cow::Borrowed(*text)).collect();
    if texts.iter().map(|text| text.len() + 16).sum::<usize>() <= room {
        return whole();
    }
    let floor = |text: &str| if quote::is_result(text) { text.len().min(REST) } else { text.len() };
    let Some(mut spare) = room.checked_sub(texts.iter().map(|text| floor(text) + 16).sum()) else {
        return whole();
    };
    let mut made: Vec<Cow<'a, str>> = Vec::with_capacity(texts.len());
    for &text in texts.iter().rev() {
        let floor = floor(text);
        let most = floor.saturating_add(spare).min(text.len());
        let shorter = (most < text.len()).then(|| quote::shorter(text, most, redacts)).flatten();
        let one = shorter.map_or(Cow::Borrowed(text), Cow::Owned);
        spare = spare.saturating_sub(one.len().saturating_sub(floor));
        made.push(one);
    }
    made.reverse();
    made
}
