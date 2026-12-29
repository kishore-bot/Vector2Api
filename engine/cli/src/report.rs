//! What a version or a template says that it has loaded. The lines of the link:
//! `file<TAB>MODULE<TAB>PATH` for a file of the app, `had<TAB>NAME` for any
//! module in `sys.modules`, and `end`. A path is from the folder of the app,
//! with `/`, and is the last part, so spaces in it are no harm.

/// The most lines of one report.
pub const MOST: usize = 50_000;

/// One file of the app that was imported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    pub module: String,
    pub path: String,
}

/// What a version had imported when it had loaded the app.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Record {
    /// In the order of their import.
    pub files: Vec<Loaded>,
    pub had: Vec<String>,
}

impl Record {
    /// Takes one line of a report. False: the line is none of a record.
    pub fn take(&mut self, line: &str) -> bool {
        let Some((word, rest)) = line.split_once('\t') else {
            return false;
        };
        match word {
            "file" => {
                let Some((module, path)) = rest.split_once('\t') else {
                    return false;
                };
                self.files.push(Loaded {
                    module: module.into(),
                    path: path.into(),
                });
            }
            "had" => self.had.push(rest.into()),
            _ => return false,
        }
        true
    }

    /// The lines that give this record again, without `end`.
    pub fn lines(&self) -> Vec<String> {
        let files = self.files.iter().map(|one| file_line(&one.module, &one.path));
        let had = self.had.iter().map(|name| format!("had\t{name}"));
        files.chain(had).collect()
    }
}

pub fn file_line(module: &str, path: &str) -> String {
    format!("file\t{module}\t{path}")
}

#[cfg(test)]
mod tests {
    use super::Record;

    #[test]
    fn a_record_is_read_back_with_spaces_in_a_path() {
        let mut record = Record::default();
        assert!(record.take("file\tshop.a\tshop/my files/a.py"));
        assert!(record.take("had\tjson"));
        assert!(!record.take("ready https://localhost:1"));
        let mut again = Record::default();
        assert!(record.lines().iter().all(|line| again.take(line)));
        assert_eq!(again, record);
    }
}
