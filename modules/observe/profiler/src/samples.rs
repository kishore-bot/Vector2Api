//! The JSON lines of the sampler: strings, frames and their counts.

use std::collections::HashMap;
use std::io::{BufRead, Read};

use serde::{Deserialize, Deserializer};

/// The longest line, the whole file, and the strings and frames that are kept.
pub(crate) const MOST_LINE: usize = 4 << 20;
pub(crate) const MOST_FILE: u64 = 64 << 20;
pub(crate) const MOST_ENTRIES: usize = 200_000;
/// The version of the records that this reads.
const VERSION: u32 = 0;

#[derive(Deserialize)]
struct Text {
    str_id: u32,
    value: String,
}

#[derive(Deserialize)]
pub(crate) struct Frame {
    pub frame_id: u32,
    pub path_str_id: u32,
    pub func_str_id: u32,
    /// 0: not known.
    #[serde(default, deserialize_with = "line_or_none")]
    pub line: u32,
}

/// The sampler writes -1 for a line that it could not read. One such frame must
/// not cost the whole result.
fn line_or_none<'de, D: Deserializer<'de>>(from: D) -> Result<u32, D::Error> {
    Ok(u32::try_from(i64::deserialize(from)?).unwrap_or(0))
}

#[derive(Deserialize)]
pub(crate) struct Count {
    pub frame_id: u32,
    #[serde(rename = "self")]
    pub own: u64,
    pub cumulative: u64,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Record {
    StringTable {
        strings: Vec<Text>,
    },
    FrameTable {
        frames: Vec<Frame>,
    },
    Agg {
        entries: Vec<Count>,
    },
    End {
        samples_total: u64,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct Head {
    v: u32,
}

/// One function: samples in it, and with what it calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Function {
    pub name: String,
    pub file: String,
    pub line: u32,
    pub own: u64,
    pub total: u64,
}

#[derive(Debug, Default)]
pub(crate) struct Samples {
    pub total: u64,
    pub functions: Vec<Function>,
    /// Strings, frames and counts over the limit.
    pub dropped: u64,
}

fn keep<V>(map: &mut HashMap<u32, V>, key: u32, value: V, dropped: &mut u64) {
    if map.len() < MOST_ENTRIES {
        map.insert(key, value);
    } else {
        *dropped += 1;
    }
}

pub(crate) fn read(input: impl BufRead) -> Result<Samples, String> {
    let mut input = input.take(MOST_FILE);
    let (mut strings, mut frames, mut counts) = (HashMap::new(), HashMap::new(), HashMap::new());
    let (mut total, mut dropped) = (None, 0);
    let mut line = Vec::new();
    loop {
        line.clear();
        let most = MOST_LINE as u64;
        let read = (&mut input).take(most).read_until(b'\n', &mut line);
        if read.map_err(|error| format!("cannot read the samples: {error}"))? == 0 {
            break;
        }
        let head: Head = serde_json::from_slice(&line).map_err(|_| "the samples are cut off or no JSON lines")?;
        if head.v != VERSION {
            return Err(format!(
                "the sampler writes records of version {}: update the module profiler",
                head.v
            ));
        }
        match serde_json::from_slice(&line).map_err(|error| format!("unknown samples: {error}"))? {
            Record::StringTable { strings: found } => {
                found
                    .into_iter()
                    .for_each(|one| keep(&mut strings, one.str_id, one.value, &mut dropped));
            }
            Record::FrameTable { frames: found } => {
                found
                    .into_iter()
                    .for_each(|one| keep(&mut frames, one.frame_id, one, &mut dropped));
            }
            Record::Agg { entries } => {
                entries
                    .into_iter()
                    .for_each(|one| keep(&mut counts, one.frame_id, one, &mut dropped));
            }
            Record::End { samples_total } => total = Some(samples_total),
            Record::Other => {}
        }
    }
    let total = total.ok_or("the samples have no end: the sampler was stopped before it wrote all")?;
    Ok(Samples {
        total,
        functions: functions(&strings, &frames, &counts, total),
        dropped,
    })
}

/// The sums of one function, and the samples and number of its busiest line.
struct Row {
    own: u64,
    total: u64,
    busiest: (u64, u64, u32),
}

/// The frames of one function are one row: the sampler names the line that ran,
/// not the line of the `def`. The row shows the line with the most samples.
pub(crate) fn functions(
    strings: &HashMap<u32, String>,
    frames: &HashMap<u32, Frame>,
    counts: &HashMap<u32, Count>,
    samples: u64,
) -> Vec<Function> {
    let text = |id: u32| strings.get(&id).map_or("?", String::as_str);
    let mut lines: HashMap<(u32, u32, u32), (u64, u64)> = HashMap::new();
    for (id, count) in counts {
        let Some(frame) = frames.get(id) else {
            continue;
        };
        let sum = lines
            .entry((frame.path_str_id, frame.func_str_id, frame.line))
            .or_default();
        sum.0 = sum.0.saturating_add(count.own);
        sum.1 = sum.1.saturating_add(count.cumulative);
    }
    let mut found: HashMap<(u32, u32), Row> = HashMap::new();
    for ((path, name, line), (own, total)) in lines {
        let row = found.entry((path, name)).or_insert(Row {
            own: 0,
            total: 0,
            busiest: (0, 0, line),
        });
        row.own = row.own.saturating_add(own);
        row.total = row.total.saturating_add(total);
        let (most_own, most_total, at) = row.busiest;
        let better = if (line == 0) == (at == 0) {
            (own, total) > (most_own, most_total) || ((own, total) == (most_own, most_total) && line < at)
        } else {
            // A line that is known goes before one that is not.
            at == 0
        };
        if better {
            row.busiest = (own, total, line);
        }
    }
    found
        .into_iter()
        .map(|((path, name), row)| Function {
            name: text(name).to_owned(),
            file: text(path).to_owned(),
            line: row.busiest.2,
            own: row.own,
            // A function that calls itself is counted once for each of its lines.
            total: row.total.min(samples),
        })
        .collect()
}
