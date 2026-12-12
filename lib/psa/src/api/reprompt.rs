//! Periodic reprompting of always-on agents, configured by command.

use serde::{Deserialize, Serialize};

/// Shortest accepted reprompt interval, in seconds.
pub const MIN_REPROMPT_INTERVAL_SECS: u64 = 10;

/// Longest default jitter, in seconds, when a schedule names none.
const MAX_DEFAULT_JITTER_SECS: u64 = 300;

/// Shows or changes an agent's reprompt schedule. Requires the `Reprompt`
/// bundle. A schedule only wakes an idle agent: ticks while it runs or after
/// an interrupt are skipped without changing the schedule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum RepromptCommand {
    /// Reports the current schedule without changing it.
    Show,
    /// Sets or replaces the schedule and makes it active.
    Set(RepromptSchedule),
    /// Stops reprompting but keeps the schedule.
    Pause,
    /// Reactivates a paused schedule, including one a fork inherited.
    Resume,
    /// Drops the schedule.
    Clear,
}

/// When and with what an idle agent is reprompted. Each wait starts when the
/// agent's run finishes, or when the schedule is set or restored, and lasts
/// the interval plus a random delay of up to the jitter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepromptSchedule {
    /// Message sent to the agent at each reprompt.
    pub prompt: String,
    /// Minimum idle time before a reprompt; at least
    /// [`MIN_REPROMPT_INTERVAL_SECS`].
    pub interval_secs: u64,
    /// Upper bound of the random delay added to each wait, so agents on the
    /// same schedule do not wake together. Defaults to a tenth of the interval,
    /// at most five minutes; zero disables it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jitter_secs: Option<u64>,
    /// Reprompt only while the agent's subagent parent is running. Requires a
    /// subagent; the schedule waits whenever the parent is not running.
    #[serde(default, skip_serializing_if = "is_false")]
    pub while_parent_busy: bool,
}

impl RepromptSchedule {
    /// The jitter bound in effect, applying the default when none was given.
    pub fn effective_jitter_secs(&self) -> u64 {
        self.jitter_secs
            .unwrap_or_else(|| (self.interval_secs / 10).min(MAX_DEFAULT_JITTER_SECS))
    }

    /// Check the schedule's own fields; parent requirements are checked by the server.
    pub fn validate(&self) -> Result<(), String> {
        if self.prompt.trim().is_empty() {
            return Err("reprompt prompt must not be empty".into());
        }
        if self.interval_secs < MIN_REPROMPT_INTERVAL_SECS {
            return Err(format!(
                "reprompt interval must be at least {MIN_REPROMPT_INTERVAL_SECS} seconds"
            ));
        }
        Ok(())
    }
}

impl RepromptCommand {
    /// Parse `/reprompt` arguments: empty shows the schedule; `pause`,
    /// `resume`, and `clear` change it; otherwise
    /// `<interval>[~<jitter>] [--while-parent-busy] <prompt>` sets it, with
    /// durations such as `90`, `30s`, `10m`, `2h`, or `1d`.
    pub fn parse(arguments: &str) -> Result<Self, String> {
        let arguments = arguments.trim();
        match arguments.to_ascii_lowercase().as_str() {
            "" => return Ok(Self::Show),
            "pause" => return Ok(Self::Pause),
            "resume" => return Ok(Self::Resume),
            "clear" => return Ok(Self::Clear),
            _ => {}
        }

        let (timing, rest) = split_word(arguments);
        let (interval, jitter) = match timing.split_once('~') {
            Some((interval, jitter)) => (interval, Some(parse_duration_secs(jitter)?)),
            None => (timing, None),
        };
        let interval_secs = parse_duration_secs(interval)?;

        let (flag, after_flag) = split_word(rest);
        let while_parent_busy = flag == "--while-parent-busy";
        let prompt = if while_parent_busy { after_flag } else { rest };

        let schedule = RepromptSchedule {
            prompt: prompt.to_owned(),
            interval_secs,
            jitter_secs: jitter,
            while_parent_busy,
        };
        schedule.validate()?;
        Ok(Self::Set(schedule))
    }

    /// Arguments as they would be typed after `/reprompt`.
    pub fn args(&self) -> String {
        match self {
            Self::Show => String::new(),
            Self::Pause => "pause".into(),
            Self::Resume => "resume".into(),
            Self::Clear => "clear".into(),
            Self::Set(schedule) => {
                let mut text = format_duration_secs(schedule.interval_secs);
                if let Some(jitter) = schedule.jitter_secs {
                    text.push('~');
                    text.push_str(&format_duration_secs(jitter));
                }
                if schedule.while_parent_busy {
                    text.push_str(" --while-parent-busy");
                }
                text.push(' ');
                text.push_str(&schedule.prompt);
                text
            }
        }
    }
}

fn split_word(text: &str) -> (&str, &str) {
    let text = text.trim_start();
    match text.split_once(char::is_whitespace) {
        Some((word, rest)) => (word, rest.trim_start()),
        None => (text, ""),
    }
}

/// Parse a duration such as `90`, `30s`, `10m`, `2h`, or `1d` into seconds.
fn parse_duration_secs(text: &str) -> Result<u64, String> {
    let invalid = || format!("invalid duration {text:?}; use a number with s, m, h, or d");
    let (digits, unit) = match text.char_indices().last() {
        Some((index, unit)) if unit.is_ascii_alphabetic() => (&text[..index], unit),
        _ => (text, 's'),
    };
    let multiplier = match unit.to_ascii_lowercase() {
        's' => 1,
        'm' => 60,
        'h' => 60 * 60,
        'd' => 24 * 60 * 60,
        _ => return Err(invalid()),
    };
    let value: u64 = digits.parse().map_err(|_| invalid())?;
    value.checked_mul(multiplier).ok_or_else(invalid)
}

/// Format seconds with the largest unit that divides them evenly.
fn format_duration_secs(secs: u64) -> String {
    const UNITS: [(u64, char); 3] = [(24 * 60 * 60, 'd'), (60 * 60, 'h'), (60, 'm')];
    for (size, unit) in UNITS {
        if secs != 0 && secs.is_multiple_of(size) {
            return format!("{}{unit}", secs / size);
        }
    }
    format!("{secs}s")
}

fn is_false(value: &bool) -> bool {
    !value
}

#[cfg(test)]
#[path = "../tests/api/reprompt/tests.rs"]
mod tests;
