//! A `.zip`, for Windows.

use std::io::{Seek, Write};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipWriter};

use super::{Content, Entry, copy};

const DAY: u64 = 86_400;

pub fn write<W: Write + Seek>(content: &Content, top: &str, time: u64, level: u32, out: W) -> Result<W, String> {
    let failed = |error: zip::result::ZipError| format!("cannot write the package: {error}");
    let mut out = ZipWriter::new(out);
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .compression_level(Some(i64::from(level)))
        .last_modified_time(date(time)?);
    for (rel, entry) in content {
        let path = format!("{top}/{rel}");
        match entry {
            Entry::File { from, sha256, program, .. } => {
                out.start_file(path, options.unix_permissions(if *program { 0o755 } else { 0o644 })).map_err(failed)?;
                copy(from, sha256, &mut out)?;
            }
            Entry::Folder => out.add_directory(path, options.unix_permissions(0o755)).map_err(failed)?,
            Entry::Link(_) => {
                return Err(format!("{rel} is a link, and a package for Windows holds none. Put the file itself there, or name it in [build] leave_out"));
            }
        }
    }
    out.finish().map_err(failed)
}

/// The day and the time of the seconds since 1970, which here are after 2020.
fn date(time: u64) -> Result<DateTime, String> {
    let (mut days, rest) = (time / DAY, time % DAY);
    let mut year = 1970u16;
    let leap = |year: u16| year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let length = |year: u16| if leap(year) { 366 } else { 365 };
    while days >= length(year) {
        days -= length(year);
        year += 1;
    }
    let mut month = 1u8;
    for size in [31, if leap(year) { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31] {
        if days < size {
            break;
        }
        days -= size;
        month += 1;
    }
    let small = |number: u64| u8::try_from(number).unwrap_or_default();
    DateTime::from_date_and_time(year, month, small(days + 1), small(rest / 3600), small(rest / 60 % 60), small(rest % 60)).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_day_is_right() {
        // date -u -d @1582934398: 28 February 2020, 23:59:58. One day later is the 29th.
        for (time, day) in [(1_582_934_398, (2020, 2, 28)), (1_583_020_798, (2020, 2, 29)), (1_609_459_200, (2021, 1, 1)), (1_735_689_598, (2024, 12, 31))] {
            let date = super::date(time).unwrap();
            assert_eq!((date.year(), date.month(), date.day()), day);
        }
    }
}
