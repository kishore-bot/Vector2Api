//! The collapsed stacks of py-spy (`--format raw`), one line for each stack:
//! `name (file:line);name (file:line) count`, the outermost frame first.

use std::collections::HashMap;
use std::io::{BufRead, Read};

use crate::samples::{Count, Frame, MOST_ENTRIES, MOST_FILE, MOST_LINE, Samples, functions};

/// Strings and frames seen so far, each with its number.
#[derive(Default)]
struct Seen {
    strings: HashMap<u32, String>,
    string_ids: HashMap<String, u32>,
    frames: HashMap<u32, Frame>,
    frame_ids: HashMap<String, u32>,
    counts: HashMap<u32, Count>,
    dropped: u64,
}

impl Seen {
    fn string(&mut self, value: &str) -> u32 {
        if let Some(id) = self.string_ids.get(value) {
            return *id;
        }
        let id = self.strings.len() as u32;
        self.strings.insert(id, value.to_owned());
        self.string_ids.insert(value.to_owned(), id);
        id
    }

    /// The number of one frame. None: over the limit.
    fn frame(&mut self, text: &str) -> Option<u32> {
        if let Some(id) = self.frame_ids.get(text) {
            return Some(*id);
        }
        if self.frames.len() >= MOST_ENTRIES {
            self.dropped += 1;
            return None;
        }
        // A name has no " (", a file may.
        let (name, place) = match text.split_once(" (") {
            Some((name, place)) => (name, place.strip_suffix(')').unwrap_or(place)),
            None => (text, ""),
        };
        let (file, line) = match place.rsplit_once(':') {
            Some((file, line)) if line.parse::<u32>().is_ok() => (file, line.parse().unwrap_or(0)),
            _ => (place, 0),
        };
        let id = self.frames.len() as u32;
        let (path_str_id, func_str_id) = (self.string(file), self.string(name));
        self.frames.insert(id, Frame { frame_id: id, path_str_id, func_str_id, line });
        self.frame_ids.insert(text.to_owned(), id);
        Some(id)
    }

    fn stack(&mut self, stack: &str, samples: u64) {
        let ids: Vec<Option<u32>> = stack.split(';').map(|frame| self.frame(frame)).collect();
        if let Some(Some(leaf)) = ids.last() {
            let count = self.count(*leaf);
            count.own = count.own.saturating_add(samples);
        }
        // A frame that is in a stack twice has been in it once.
        let mut once: Vec<u32> = ids.into_iter().flatten().collect();
        once.sort_unstable();
        once.dedup();
        for id in once {
            let count = self.count(id);
            count.cumulative = count.cumulative.saturating_add(samples);
        }
    }

    fn count(&mut self, frame_id: u32) -> &mut Count {
        self.counts.entry(frame_id).or_insert(Count { frame_id, own: 0, cumulative: 0 })
    }
}

pub(crate) fn read(input: impl BufRead) -> Result<Samples, String> {
    let mut input = input.take(MOST_FILE);
    let (mut seen, mut total) = (Seen::default(), 0_u64);
    let mut line = String::new();
    loop {
        line.clear();
        let read = (&mut input).take(MOST_LINE as u64).read_line(&mut line);
        if read.map_err(|error| format!("cannot read the samples: {error}"))? == 0 {
            break;
        }
        let found = line
            .strip_suffix('\n')
            .and_then(|whole| whole.trim_end_matches('\r').rsplit_once(' '))
            .and_then(|(stack, count)| Some((stack, count.parse::<u64>().ok()?)));
        let (stack, samples) = found.ok_or("the samples are cut off or not the raw format of py-spy")?;
        total = total.saturating_add(samples);
        seen.stack(stack, samples);
    }
    Ok(Samples {
        total,
        functions: functions(&seen.strings, &seen.frames, &seen.counts, total),
        dropped: seen.dropped,
    })
}
