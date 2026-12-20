//! A job's log, by phase. A phase starts with a line `== <n>. <name>`, from the job itself or
//! from the Box's scripts, and ends when the next one starts or the job closes it.
//!
//! Two rules keep secrets out. Every line is stored with the job's known secrets blanked, by the
//! [`Redactor`] that the session pages use, without its shape rules: a launch's log names
//! private addresses and host names on purpose. And
//! once the withheld phase begins (a launch's pairing, whose output holds a token), nothing a
//! process prints is stored: it is handed back to the job in memory, and only lines known to be
//! safe may be written afterwards.

use laravel::model::{create, update};

use crate::actions::redact::Redactor;
use crate::actions::repository_secrets::MIN_LINE_CHARS;
use crate::models::{Job, JobLine, JobPhase, PhaseOutcome};

pub struct JobLog {
    job_id: u64,
    phase: Option<OpenPhase>,
    /// The name of the phase from which process output is withheld.
    withheld_phase: Option<&'static str>,
    /// What processes printed since the withheld phase began. `Some` from then on, for good.
    withheld: Option<Vec<String>>,
    secrets: Redactor,
    /// The unfinished last line of each stream. They are apart so that a line of `sc` on stderr
    /// cannot split a heading or a secret on stdout.
    partial: [String; 2],
}

/// Which of a process's streams a chunk came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    Stdout,
    Stderr,
}

struct OpenPhase {
    record: JobPhase,
    /// Whether a step of the Box's scripts started in this phase (`-- name: what`).
    steps: bool,
    /// Whether a step did or failed something (`   done 3s`), as opposed to `already`.
    did: bool,
    outcome: Option<PhaseOutcome>,
}

impl JobLog {
    pub fn open(job: &Job) -> Self {
        Self {
            job_id: job.id,
            phase: None,
            withheld_phase: None,
            withheld: None,
            secrets: Redactor::shapes(),
            partial: [String::new(), String::new()],
        }
    }

    /// The job's log, with its last phase open again when an attempt before left it open: a
    /// Launch that waits for a build (#472) writes on in the phase it began.
    pub async fn reopen(job: &Job) -> laravel::Result<Self> {
        let mut log = Self::open(job);
        let last = JobPhase::query()
            .filter(JobPhase::job_id.eq(job.id))
            .order_by(JobPhase::id.desc())
            .first()
            .await?;
        log.phase = last.filter(|phase| phase.ended_at.is_none()).map(|record| OpenPhase {
            record,
            steps: false,
            did: false,
            outcome: None,
        });

        Ok(log)
    }

    /// Process output is not stored from the phase of this name on.
    pub fn withhold_from(mut self, phase: &'static str) -> Self {
        self.withheld_phase = Some(phase);
        self
    }

    /// Values that must never be stored, should a tool echo one, added to the ones the log knows.
    /// The log is stored by line, so each line of a value of several lines is one too, and a line
    /// shorter than `MIN_LINE_CHARS` is left alone.
    pub fn redact<'a>(&mut self, values: impl IntoIterator<Item = &'a str>) {
        let known = std::mem::take(&mut self.secrets);
        self.secrets = known.and(values.into_iter().map(str::to_owned), MIN_LINE_CHARS);
    }

    /// Also every value `known` knows. Values added before stay.
    pub fn redact_known(&mut self, known: Redactor) {
        self.secrets = known.merged(std::mem::take(&mut self.secrets));
    }

    /// Starts a phase, closing the one before.
    pub async fn begin(&mut self, number: u32, name: &str) -> laravel::Result<()> {
        self.end_phase(None).await?;
        if self.withheld_phase == Some(name) {
            self.withheld.get_or_insert_default();
        }
        let safe_name = self.secrets.known_values(name, "[redacted]");
        let record = create!(JobPhase {
            job_id: self.job_id,
            number: number,
            name: safe_name.as_ref(),
            started_at: laravel::now(),
        })
        .await?;
        self.phase = Some(OpenPhase {
            record,
            steps: false,
            did: false,
            outcome: None,
        });

        Ok(())
    }

    /// Sets how the open phase ends when it is closed, instead of `done`.
    pub fn outcome(&mut self, outcome: PhaseOutcome) {
        if let Some(phase) = &mut self.phase {
            phase.outcome = Some(outcome);
        }
    }

    /// Closes the open phase with this outcome.
    pub async fn end(&mut self, outcome: PhaseOutcome) -> laravel::Result<()> {
        self.end_phase(Some(outcome)).await
    }

    /// The open phase, as `4. box`.
    pub fn phase(&self) -> Option<String> {
        self.phase
            .as_ref()
            .map(|phase| format!("{}. {}", phase.record.number, phase.record.name))
    }

    /// The open phase's number.
    pub fn phase_number(&self) -> Option<u32> {
        self.phase.as_ref().map(|phase| phase.record.number)
    }

    /// A line of the job's own, stored even in the withheld phase. Never pass process output.
    pub async fn say(&mut self, text: impl AsRef<str>) -> laravel::Result<()> {
        for line in text.as_ref().lines() {
            self.store(line).await?;
        }

        Ok(())
    }

    /// What a process printed, as it arrives. Returns the whole lines that were stored, so the
    /// job can read what the Box says; a withheld line is not among them.
    pub async fn output(&mut self, stream: Stream, chunk: &str) -> laravel::Result<Vec<String>> {
        let at = stream as usize;
        self.partial[at].push_str(chunk);
        let mut stored = Vec::new();
        while let Some(end) = self.partial[at].find('\n') {
            let line: String = self.partial[at].drain(..=end).collect();
            if let Some(line) = self.line(line.trim_end_matches(['\n', '\r'])).await? {
                stored.push(line);
            }
        }

        Ok(stored)
    }

    /// Ends a process's output: a last line without a newline counts too.
    pub async fn flush(&mut self) -> laravel::Result<Vec<String>> {
        let mut stored = Vec::new();
        for at in 0..self.partial.len() {
            let line = std::mem::take(&mut self.partial[at]);
            if !line.is_empty() {
                stored.extend(self.line(line.trim_end_matches('\r')).await?);
            }
        }

        Ok(stored)
    }

    /// What processes printed since the withheld phase began. It is in memory only.
    pub fn withheld(&self) -> &[String] {
        self.withheld.as_deref().unwrap_or_default()
    }

    async fn line(&mut self, line: &str) -> laravel::Result<Option<String>> {
        if let Some((number, name)) = heading(line) {
            self.begin(number, name).await?;
            return Ok(None);
        }
        if let Some(withheld) = &mut self.withheld {
            withheld.push(line.to_owned());
            return Ok(None);
        }
        if let Some(phase) = &mut self.phase {
            phase.steps |= line.starts_with("-- ");
            phase.did |= step_did_something(line);
        }
        self.store(line).await?;

        Ok(Some(line.to_owned()))
    }

    async fn store(&mut self, line: &str) -> laravel::Result<()> {
        let text = self.secrets.known_values(line, "[redacted]");
        create!(JobLine {
            job_id: self.job_id,
            job_phase_id: self.phase.as_ref().map(|phase| phase.record.id),
            text: text.as_ref(),
        })
        .await?;

        Ok(())
    }

    async fn end_phase(&mut self, outcome: Option<PhaseOutcome>) -> laravel::Result<()> {
        let Some(phase) = self.phase.take() else {
            return Ok(());
        };
        // kitchen-setup's rule: a phase of the Box's scripts in which no step did anything was
        // there already.
        let unchanged = phase.steps && !phase.did;
        let outcome = outcome.or(phase.outcome).unwrap_or(if unchanged {
            PhaseOutcome::Already
        } else {
            PhaseOutcome::Done
        });
        let mut record = phase.record;
        update!(record {
            outcome: outcome,
            ended_at: laravel::now(),
        })
        .await?;

        Ok(())
    }
}

/// `== 4. box` is a phase heading: `(4, "box")`.
fn heading(line: &str) -> Option<(u32, &str)> {
    let (number, name) = line.strip_prefix("== ")?.split_once(". ")?;
    let valid = !name.is_empty()
        && name.len() <= 40
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, ' ' | '-' | '.'));

    valid.then_some((number.parse().ok()?, name))
}

/// `   done 3s` or `   failed 3s`: the step before changed the Box, or tried to.
fn step_did_something(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("   ") else {
        return false;
    };
    let Some(seconds) = rest.strip_prefix("done ").or_else(|| rest.strip_prefix("failed ")) else {
        return false;
    };

    seconds
        .strip_suffix('s')
        .is_some_and(|digits| !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::{heading, step_did_something};

    #[test]
    fn headings_and_step_ends_are_told_from_other_lines() {
        assert_eq!(heading("== 4. box"), Some((4, "box")));
        assert_eq!(heading("== 4. box: done, 3s"), None);
        assert_eq!(heading("=== 4. box"), None);
        assert!(step_did_something("   done 12s"));
        assert!(step_did_something("   failed 1s"));
        assert!(!step_did_something("   already 0s"));
        assert!(!step_did_something("   done soon"));
    }
}
