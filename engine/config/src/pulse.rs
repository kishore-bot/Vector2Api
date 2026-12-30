//! `[pulse]`: what the engine records of its requests. Off until `enabled = true`.
//! The module `pulse` reads the same section for `permission`.

use v2_core::{StartupError, refuse};
use v2_schema::Type;

use crate::file::Config;
use crate::settings::{TEXT, number, optional};

/// `[pulse]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PulseSettings {
    pub enabled: bool,
    /// Keep one of this many good requests as a record; 0 keeps errors and slow ones only.
    pub sample_every: u64,
    pub slow_ms: u64,
    /// The records that wait for a reader.
    pub keep: usize,
    /// Addresses or blocks whose `traceparent` is believed.
    pub trust: Vec<String>,
    /// Serve `/metrics` (module pulse).
    pub metrics: bool,
    /// Serve `/healthz` and `/readyz` (module pulse).
    pub health: bool,
    /// Also keep the texts of agent runs, redacted and cut. Only in `dev`.
    pub agent_texts: bool,
    /// A caller on this computer reads the numbers without the permission. Only `dev`
    /// does so by itself: a proxy on the same computer that adds no header looks like
    /// such a caller, and with it everybody behind it.
    pub local: bool,
}

impl Config {
    /// `[pulse]`, checked. All defaults when the file has no such section.
    ///
    /// # Errors
    /// A value is out of range, or a path is switched on while Pulse is off.
    pub fn pulse(&mut self) -> Result<PulseSettings, StartupError> {
        let trust = Type::List {
            item: Box::new(TEXT),
            min_len: 0,
            max_len: 64,
            unique: false,
        };
        let dev = self.flavor == "dev";
        let local = if dev { "true" } else { "false" };
        let fields = vec![
            optional("enabled", Type::Bool, "false"),
            optional("sample_every", number(0, 1_000_000), "0"),
            optional("slow_ms", number(0, 86_400_000), "100"),
            optional("keep", number(1, 65_536), "1024"),
            optional("trust", trust, "[]"),
            optional("metrics", Type::Bool, "false"),
            optional("health", Type::Bool, "false"),
            optional("agent_texts", Type::Bool, "false"),
            optional("local", Type::Bool, local),
            optional("permission", TEXT, "\"pulse.read\""),
            // The module `pulse` reads this one too.
            optional("ready_timeout", number(1, 60), "2"),
        ];
        let mut values = self.fields("pulse", "PulseSettings", fields)?;
        let settings = PulseSettings {
            enabled: values.flag().unwrap_or(false),
            sample_every: values.number().unwrap_or(0),
            slow_ms: values.number().unwrap_or(100),
            keep: values.number().unwrap_or(1024),
            trust: values.texts().unwrap_or_default(),
            metrics: values.flag().unwrap_or(false),
            health: values.flag().unwrap_or(false),
            agent_texts: values.flag().unwrap_or(false),
            local: values.flag().unwrap_or(dev),
        };
        if settings.agent_texts && self.flavor != "dev" {
            refuse!(
                "vector.toml [pulse] agent_texts = true writes questions, answers and tool arguments to disk, \
                 which only the flavor dev may do. Remove it, or set it under [flavors.dev.pulse] only."
            );
        }
        if settings.agent_texts && !settings.enabled {
            refuse!("vector.toml [pulse] agent_texts needs enabled = true. Set it, or remove agent_texts.");
        }
        if !settings.enabled && (settings.metrics || settings.health) {
            refuse!("vector.toml [pulse]: metrics and health need enabled = true. Set it, or remove them.");
        }
        Ok(settings)
    }
}

#[cfg(test)]
mod tests {
    use crate::Config;

    fn read(text: &str) -> Result<super::PulseSettings, v2_core::StartupError> {
        Config::of_text(text, "dev")?.pulse()
    }

    #[test]
    fn texts_of_agents_are_off_and_only_dev_may_turn_them_on() {
        let text = "[pulse]\nenabled = true\nagent_texts = true\n";
        assert!(!read("[pulse]\nenabled = true\n").expect("usual").agent_texts);
        assert!(read(text).expect("dev").agent_texts);
        assert!(read("[pulse]\nagent_texts = true\n").is_err());
        for flavor in ["uat", "release"] {
            let refused = Config::of_text(text, flavor).and_then(|mut config| config.pulse());
            assert!(refused.is_err(), "{flavor}");
        }
    }

    #[test]
    fn a_caller_on_this_computer_is_trusted_in_dev_only_unless_the_file_says_so() {
        let local = |text: &str, flavor: &str| {
            Config::of_text(text, flavor).and_then(|mut config| config.pulse()).expect("reads").local
        };
        for (flavor, usual) in [("dev", true), ("uat", false), ("release", false)] {
            assert_eq!(local("", flavor), usual, "{flavor}");
            assert!(local("[pulse]\nlocal = true\n", flavor), "{flavor}");
            assert!(!local("[pulse]\nlocal = false\n", flavor), "{flavor}");
        }
    }

    #[test]
    fn pulse_is_off_by_default_and_paths_need_it() {
        let usual = read("").expect("defaults");
        assert!(!usual.enabled && !usual.metrics && !usual.health);
        assert_eq!((usual.sample_every, usual.slow_ms, usual.keep), (0, 100, 1024));
        assert!(read("[pulse]\nmetrics = true\n").is_err());
        assert!(read("[pulse]\nenabled = true\nkeep = 0\n").is_err());
        assert!(read("[pulse]\nready_timeout = 0\n").is_err() && read("[pulse]\nready_timeout = 5\n").is_ok());
        assert!(read("[pulse]\nenabled = true\nmetrics = true\ntrust = [\"10.0.0.0/8\"]\n").is_ok());
    }
}
