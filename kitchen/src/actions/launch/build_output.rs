//! What a Dockerfile image's `docker build` leaves in the Launch log (#472). A cold build prints
//! thousands of lines, so the log gets the builder script's own lines (`-- ` and `!! `) as they
//! come, and Docker's lines only when the build ends: the last [`TAIL`] when it worked, all of
//! them, up to [`KEPT`], when it failed. Every line passes the shape rules of `redact` first.

use std::collections::VecDeque;

use laravel::process::{OutputKind, Process, ProcessTimedOut};
use laravel::stream::StreamExt;

use super::run::{Failure, stop};
use crate::actions::job_log::JobLog;
use crate::actions::redact;

/// How many of Docker's last lines a build that worked leaves in the log.
pub const TAIL: usize = 60;
/// The most of Docker's lines a failed build leaves in the log: its last ones.
pub const KEPT: usize = 5_000;

/// The builder's output as it arrives, stdout and stderr apart so a line of one cannot split a
/// line of the other.
#[derive(Debug, Default)]
pub struct BuildOutput {
    partial: [String; 2],
    kept: VecDeque<String>,
    total: usize,
}

impl BuildOutput {
    /// Takes a chunk of one stream. Returns the script's own lines in it, for the log now.
    pub fn take(&mut self, stream: usize, chunk: &str) -> Vec<String> {
        self.partial[stream].push_str(chunk);
        let mut said = Vec::new();
        while let Some(end) = self.partial[stream].find('\n') {
            let line: String = self.partial[stream].drain(..=end).collect();
            self.line(line.trim_end_matches(['\n', '\r']), &mut said);
        }

        said
    }

    /// Ends the output: a last line without a newline counts too.
    pub fn finish(&mut self) -> Vec<String> {
        let mut said = Vec::new();
        for stream in 0..self.partial.len() {
            let line = std::mem::take(&mut self.partial[stream]);
            if !line.is_empty() {
                self.line(line.trim_end_matches('\r'), &mut said);
            }
        }

        said
    }

    /// The lines of Docker's output the log gets, with a heading that says how many there were.
    pub fn report(self, succeeded: bool) -> Vec<String> {
        if self.total == 0 {
            return Vec::new();
        }
        let shown = if succeeded {
            TAIL.min(self.kept.len())
        } else {
            self.kept.len()
        };
        let heading = if shown == self.total {
            format!("Dockerfile image: docker build printed {} lines:", self.total)
        } else {
            format!(
                "Dockerfile image: docker build printed {} lines; the last {shown}:",
                self.total
            )
        };
        let skip = self.kept.len() - shown;

        std::iter::once(heading)
            .chain(self.kept.into_iter().skip(skip))
            .collect()
    }

    fn line(&mut self, line: &str, said: &mut Vec<String>) {
        if line.starts_with("-- ") || line.starts_with("!! ") {
            said.push(line.to_owned());
            return;
        }
        self.total += 1;
        if self.kept.len() == KEPT {
            self.kept.pop_front();
        }
        self.kept.push_back(line.to_owned());
    }
}

/// Runs the builder's script and logs its output as [`BuildOutput`] decides. Returns the exit
/// code, or `None` when it ran out of time.
pub(super) async fn run(process: Process, log: &mut JobLog) -> Result<Option<i32>, Failure> {
    let mut running = match process.quietly().start() {
        Ok(running) => running,
        Err(error) => {
            log.say(format!("could not run sc: {error}")).await?;
            return stop("The Kitchen could not run `sc`. An operator must check KITCHEN_SC_BIN.");
        }
    };
    let mut output = BuildOutput::default();
    {
        let mut chunks = running.chunks();
        while let Some(chunk) = chunks.next().await {
            let stream = match chunk.kind() {
                OutputKind::Stdout => 0,
                OutputKind::Stderr => 1,
            };
            for line in output.take(stream, &chunk.text()) {
                log.say(redact::redact(&line)).await?;
            }
        }
    }
    for line in output.finish() {
        log.say(redact::redact(&line)).await?;
    }

    let exit = match running.wait().await {
        Ok(result) => result.exit_code(),
        Err(error) if error.is::<ProcessTimedOut>() => None,
        Err(error) => return Err(error.into()),
    };
    for line in output.report(exit == Some(0)) {
        log.say(redact::redact(&line)).await?;
    }
    if exit.is_none() {
        log.say("!! the command did not finish in time and was stopped").await?;
    }

    Ok(exit)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(count: usize) -> String {
        (1..=count).map(|n| format!("#{n} step\n")).collect()
    }

    #[test]
    fn the_scripts_lines_come_at_once_and_dockers_wait_for_the_end() {
        let mut output = BuildOutput::default();
        assert_eq!(
            output.take(0, "-- base: docker build\n#1 [internal] load"),
            ["-- base: docker build"]
        );
        assert_eq!(output.take(1, "!! no daemon\n"), ["!! no daemon"]);
        assert!(output.take(0, " build definition\n").is_empty());
        assert!(output.finish().is_empty());
        assert_eq!(
            output.report(true),
            [
                "Dockerfile image: docker build printed 1 lines:",
                "#1 [internal] load build definition"
            ]
        );
    }

    #[test]
    fn a_build_that_worked_leaves_the_last_lines_and_one_that_failed_leaves_all() {
        let mut worked = BuildOutput::default();
        worked.take(0, &lines(3_400));
        let report = worked.report(true);
        assert_eq!(report.len(), TAIL + 1);
        assert_eq!(
            report[0],
            "Dockerfile image: docker build printed 3400 lines; the last 60:"
        );
        assert_eq!(report[TAIL], "#3400 step");

        let mut failed = BuildOutput::default();
        failed.take(0, &lines(3_400));
        let report = failed.report(false);
        assert_eq!(report.len(), 3_401);
        assert_eq!(report[1], "#1 step");
    }

    #[test]
    fn a_failed_build_that_printed_too_much_leaves_its_last_kept_lines() {
        let mut output = BuildOutput::default();
        output.take(0, &lines(KEPT + 10));
        let report = output.report(false);
        assert_eq!(report.len(), KEPT + 1);
        assert_eq!(report[1], "#11 step");
        assert!(report[0].contains(&format!("printed {} lines; the last {KEPT}:", KEPT + 10)));
    }

    #[test]
    fn a_last_line_without_a_newline_counts() {
        let mut output = BuildOutput::default();
        output.take(1, "-- built");
        assert_eq!(output.finish(), ["-- built"]);
        assert!(output.report(true).is_empty());
    }
}
