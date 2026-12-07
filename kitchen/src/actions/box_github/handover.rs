//! Which renewal secrets the Kitchen accepts for one Box, as a state machine.
//!
//! The Kitchen cannot see what a Box holds. A Launch sends a secret, and the Box has it once
//! `box.sh secrets` wrote it, which the Kitchen learns in two ways: a renewal arrives with that
//! secret, or the launch log reaches phase 4. The table calls both "proof", and only the first
//! is one (below). The rule in every state: **the Kitchen accepts the secret the Box holds, and
//! at most one other, and that only until it takes the Box to hold the new one.**
//!
//! | State | The Kitchen accepts | The Box may hold |
//! |---|---|---|
//! | `Empty` | nothing | nothing |
//! | `Held { current }` | `current` | `current` |
//! | `Offered { current, next }` | `current`, `next` | `current` or `next` |
//!
//! | Event | `Empty` | `Held { c }` | `Offered { c, n }` |
//! |---|---|---|---|
//! | a Launch offers, same repository | `Offered { -, new }` | `Offered { c, new }` | unchanged: the Launch hands out `n` again |
//! | a Launch offers, the repository has another id | `Offered { -, new }` | `Offered { -, new }` | `Offered { -, new }` |
//! | the Box wrote the secret it was sent | - | - | unchanged: the Kitchen did not see it |
//! | proof of `n` (phase 4, or a renewal with `n`) | unchanged | unchanged | `Held { n }`: `c` ends |
//! | a renewal with `c` | refused | renews | renews, unchanged |
//! | the Launch fails, or its job runs again | unchanged | unchanged | unchanged |
//! | the Box is deleted | the record goes, and every secret with it |||
//!
//! A secret travels to the Box alone, on the stdin of `box.sh secrets`. So whoever renews with
//! `n` is the Box, or has a copy made on the Box after the Box wrote it: a renewal with `n`
//! proves that the Box holds `n`.
//!
//! The line `== 4. box` is a signal and no proof. The Launch's command prints it after
//! `box.sh secrets` ended well, but it arrives in the Box's output, merged with stderr. Whoever
//! can write to that output, with a shell on the Box or through a file an earlier setup task
//! left that prints at login, can print it before the Box wrote. The Kitchen then promotes `n`
//! while the Box holds `c`, and the Box's renewals are refused until the next Launch, which
//! offers a new secret beside `n` and writes it. A forged signal yields no secret and no token,
//! and the same actor can delete the Box's secret file. The exit status of `box.sh secrets`, run
//! as a step of its own, would be a signal the output cannot forge; it costs every Launch one
//! more `sc connect`, and `implementation-notes.md` records why it was not built.
//!
//! A pending secret is never replaced by a newer one. The Box may hold it already, and a third
//! secret beside `c` and `n` would leave one of the three unaccepted. So a Launch that finds one
//! pending sends that one again.
//!
//! One event breaks the rule on purpose. A repository with another id was deleted and created
//! again under its name, so GitHub gives the App no token for the old id and neither old secret
//! renewed anything any more. Both end, and the Box gets its only working secret when the Launch
//! writes it.

use sha2::{Digest, Sha256};

/// SHA-256 hex of a renewal secret. The Kitchen finds a Box by it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretHash(String);

impl SecretHash {
    pub fn of(secret: &str) -> Self {
        Self(
            Sha256::digest(secret)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
        )
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Handover {
    /// No Launch has sent this Box a secret.
    Empty,
    /// The Box proved it holds `current`.
    Held { current: SecretHash },
    /// A Launch sent `next`, and the Box has not proved yet that it holds it.
    Offered {
        current: Option<SecretHash>,
        next: SecretHash,
    },
}

/// Which of a Box's secrets a renewal came with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Matched {
    Current,
    Next,
}

impl Matched {
    /// One word for the log.
    pub fn word(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::Next => "next",
        }
    }
}

/// Which secret a Launch sends the Box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sends {
    /// The new one it made.
    New,
    /// The one a Launch before offered, which the Box may hold already.
    Pending,
}

/// Whether the Launch is for the repository the Box's secrets were made for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Repository {
    Same,
    /// GitHub knows the repository by another id than at the Launch before.
    Other,
}

impl Handover {
    /// The state a Box's record holds: the hashes of its current and its next secret.
    pub fn of(current: Option<&str>, next: Option<&str>) -> Self {
        let hash = |hash: &str| SecretHash(hash.to_owned());
        match (current, next) {
            (current, Some(next)) => Self::Offered {
                current: current.map(hash),
                next: hash(next),
            },
            (Some(current), None) => Self::Held { current: hash(current) },
            (None, None) => Self::Empty,
        }
    }

    pub fn current(&self) -> Option<&SecretHash> {
        match self {
            Self::Empty => None,
            Self::Held { current } => Some(current),
            Self::Offered { current, .. } => current.as_ref(),
        }
    }

    pub fn next(&self) -> Option<&SecretHash> {
        match self {
            Self::Offered { next, .. } => Some(next),
            Self::Empty | Self::Held { .. } => None,
        }
    }

    /// Whether a secret with this hash renews, and as which of the two.
    pub fn accepts(&self, hash: &SecretHash) -> Option<Matched> {
        if self.current() == Some(hash) {
            Some(Matched::Current)
        } else if self.next() == Some(hash) {
            Some(Matched::Next)
        } else {
            None
        }
    }

    /// A Launch is about to send the Box a secret. `new` is the hash of the one it made, which
    /// is offered unless one is pending.
    pub fn offered(self, new: SecretHash, repository: Repository) -> (Self, Sends) {
        match (self, repository) {
            (pending @ Self::Offered { .. }, Repository::Same) => (pending, Sends::Pending),
            (state, Repository::Same) => (
                Self::Offered {
                    current: state.current().cloned(),
                    next: new,
                },
                Sends::New,
            ),
            (_, Repository::Other) => (
                Self::Offered {
                    current: None,
                    next: new,
                },
                Sends::New,
            ),
        }
    }

    /// The Box proved it holds the secret with this hash. For the pending one, that ends the
    /// secret before it. For any other, nothing changes.
    pub fn proved(self, hash: &SecretHash) -> Self {
        match self {
            Self::Offered { next, .. } if next == *hash => Self::Held { current: next },
            state => state,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Box and the Kitchen's record of it. Secrets are numbered as Launches make them.
    #[derive(Clone, Debug)]
    struct World {
        kitchen: Handover,
        box_holds: Option<u32>,
        made: u32,
        /// The secrets the Box wrote at some time. Only these can have been copied.
        written: Vec<u32>,
        /// The repository was created again and no Launch has written a secret since.
        repository_gone: bool,
    }

    #[derive(Clone, Copy, Debug)]
    enum Step {
        /// A Launch, or the second attempt of its job, that fails before the Box wrote the secret.
        LaunchFailsBeforeTheBoxWrote(Repository),
        /// The Box wrote the secret and the stream ended before `== 4. box` reached the Kitchen.
        LaunchLosesTheBoxAfterItWrote(Repository),
        /// The launch log reached phase 4. What follows, success or failure, changes nothing.
        LaunchReachesPhase4(Repository),
        /// The Box renews with what it holds.
        BoxRenews,
        /// Somebody renews with a copy of the secret of this number, if the Box ever wrote it.
        Renews(u32),
    }
    use Step::*;

    fn hash(number: u32) -> SecretHash {
        static HASHES: std::sync::LazyLock<Vec<SecretHash>> = std::sync::LazyLock::new(|| {
            (0..=8)
                .map(|number| SecretHash::of(&format!("kitchen_box_{number}")))
                .collect()
        });

        HASHES[number as usize].clone()
    }

    impl World {
        fn new() -> Self {
            Self {
                kitchen: Handover::Empty,
                box_holds: None,
                made: 0,
                written: Vec::new(),
                repository_gone: false,
            }
        }

        fn accepted(&self) -> Vec<u32> {
            (1..=self.made)
                .filter(|number| self.kitchen.accepts(&hash(*number)).is_some())
                .collect()
        }

        fn renew(&mut self, number: u32) {
            let hash = hash(number);
            if self.kitchen.accepts(&hash).is_some() {
                self.kitchen = self.kitchen.clone().proved(&hash);
            }
        }

        fn launch(&mut self, repository: Repository, writes: bool, phase_4: bool) {
            self.made += 1;
            let (kitchen, sends) = self.kitchen.clone().offered(hash(self.made), repository);
            let sent = match sends {
                Sends::New => self.made,
                Sends::Pending => (1..self.made)
                    .find(|number| kitchen.next() == Some(&hash(*number)))
                    .expect("the pending secret is one a Launch made"),
            };
            self.kitchen = kitchen;
            if repository == Repository::Other {
                self.repository_gone = true;
            }
            if writes {
                self.box_holds = Some(sent);
                self.written.push(sent);
                self.repository_gone = false;
            }
            if phase_4 {
                self.kitchen = self.kitchen.clone().proved(&hash(sent));
            }
        }

        fn step(&mut self, step: Step) {
            match step {
                LaunchFailsBeforeTheBoxWrote(repository) => self.launch(repository, false, false),
                LaunchLosesTheBoxAfterItWrote(repository) => self.launch(repository, true, false),
                LaunchReachesPhase4(repository) => self.launch(repository, true, true),
                BoxRenews => {
                    if let Some(held) = self.box_holds {
                        self.renew(held);
                    }
                }
                Renews(number) => {
                    if self.written.contains(&number) {
                        self.renew(number);
                    }
                }
            }
        }

        /// The rule of the module, checked against what the Box holds.
        fn check(&self, after: &[Step]) {
            let accepted = self.accepted();
            assert!(
                accepted.len() <= 2,
                "more than two secrets renew after {after:?}: {self:?}"
            );
            if matches!(self.kitchen, Handover::Held { .. } | Handover::Empty) {
                assert!(
                    accepted.len() <= 1,
                    "a settled Box has two secrets after {after:?}: {self:?}"
                );
            }
            if let Some(held) = self.box_holds
                && !self.repository_gone
            {
                assert!(
                    accepted.contains(&held),
                    "the Box holds secret {held}, which does not renew, after {after:?}: {self:?}"
                );
            }
        }
    }

    fn run(steps: &[Step]) -> World {
        let mut world = World::new();
        for (index, step) in steps.iter().enumerate() {
            world.step(*step);
            world.check(&steps[..=index]);
        }

        world
    }

    use Repository::{Other, Same};

    /// `(what, steps, the secret the Box holds, the secrets that renew)`.
    type Case = (&'static str, &'static [Step], Option<u32>, &'static [u32]);

    #[test]
    fn the_secrets_that_renew_after_each_history() {
        let cases: &[Case] = &[
            ("a first Launch", &[LaunchReachesPhase4(Same)], Some(1), &[1]),
            (
                "a first Launch that fails before the Box wrote",
                &[LaunchFailsBeforeTheBoxWrote(Same)],
                None,
                &[1],
            ),
            (
                "a successful Launch ends the secret before it at once",
                &[LaunchReachesPhase4(Same), LaunchReachesPhase4(Same)],
                Some(2),
                &[2],
            ),
            (
                "a Launch that fails early leaves the Box its working secret",
                &[LaunchReachesPhase4(Same), LaunchFailsBeforeTheBoxWrote(Same)],
                Some(1),
                &[1, 2],
            ),
            (
                "the review's history: the Box took secret 2 unseen, and the next Launch fails early",
                &[
                    LaunchReachesPhase4(Same),
                    LaunchLosesTheBoxAfterItWrote(Same),
                    LaunchFailsBeforeTheBoxWrote(Same),
                ],
                Some(2),
                &[1, 2],
            ),
            (
                "the same, and the Box then renews: its secret is the only one",
                &[
                    LaunchReachesPhase4(Same),
                    LaunchLosesTheBoxAfterItWrote(Same),
                    LaunchFailsBeforeTheBoxWrote(Same),
                    BoxRenews,
                ],
                Some(2),
                &[2],
            ),
            (
                "the second attempt of a job sends the pending secret again",
                &[
                    LaunchReachesPhase4(Same),
                    LaunchLosesTheBoxAfterItWrote(Same),
                    LaunchReachesPhase4(Same),
                ],
                Some(2),
                &[2],
            ),
            (
                "a retry after an early failure sends the pending secret, not a third",
                &[
                    LaunchReachesPhase4(Same),
                    LaunchFailsBeforeTheBoxWrote(Same),
                    LaunchFailsBeforeTheBoxWrote(Same),
                    LaunchReachesPhase4(Same),
                ],
                Some(2),
                &[2],
            ),
            (
                "a renewal with the old secret proves nothing",
                &[LaunchReachesPhase4(Same), LaunchFailsBeforeTheBoxWrote(Same), Renews(1)],
                Some(1),
                &[1, 2],
            ),
            (
                "a copy of the old secret stops renewing when the Box proves the new one",
                &[
                    LaunchReachesPhase4(Same),
                    LaunchLosesTheBoxAfterItWrote(Same),
                    Renews(1),
                    BoxRenews,
                    Renews(1),
                ],
                Some(2),
                &[2],
            ),
            (
                "a secret that never renewed proves nothing",
                &[LaunchReachesPhase4(Same), Renews(7)],
                Some(1),
                &[1],
            ),
            (
                "a repository created again ends both secrets, and the Launch writes the new one",
                &[
                    LaunchReachesPhase4(Same),
                    LaunchLosesTheBoxAfterItWrote(Same),
                    LaunchReachesPhase4(Other),
                ],
                Some(3),
                &[3],
            ),
            (
                "a repository created again, and the Launch fails early: the Box's secret was dead already",
                &[LaunchReachesPhase4(Same), LaunchFailsBeforeTheBoxWrote(Other)],
                Some(1),
                &[2],
            ),
        ];

        for (what, steps, box_holds, renew) in cases {
            let world = run(steps);

            assert_eq!(world.box_holds, *box_holds, "{what}");
            assert_eq!(world.accepted(), *renew, "{what}");
        }
    }

    /// Every history of up to six steps keeps the rule.
    #[test]
    fn no_history_leaves_the_box_a_secret_that_does_not_renew() {
        let alphabet = [
            LaunchFailsBeforeTheBoxWrote(Same),
            LaunchLosesTheBoxAfterItWrote(Same),
            LaunchReachesPhase4(Same),
            LaunchFailsBeforeTheBoxWrote(Other),
            LaunchLosesTheBoxAfterItWrote(Other),
            LaunchReachesPhase4(Other),
            BoxRenews,
            Renews(1),
            Renews(2),
        ];
        fn walk(alphabet: &[Step], world: &World, steps: &mut Vec<Step>, histories: &mut u32) {
            *histories += 1;
            if steps.len() == 6 {
                return;
            }
            for step in alphabet {
                let mut next = world.clone();
                steps.push(*step);
                next.step(*step);
                next.check(steps);
                walk(alphabet, &next, steps, histories);
                steps.pop();
            }
        }
        let mut histories = 0_u32;
        walk(&alphabet, &World::new(), &mut Vec::new(), &mut histories);

        assert_eq!(histories, (0..=6).map(|length| 9_u32.pow(length)).sum::<u32>());
    }

    #[test]
    fn a_record_reads_back_as_the_state_it_was_written_from() {
        assert_eq!(Handover::of(None, None), Handover::Empty);
        assert_eq!(
            Handover::of(Some("c"), None).accepts(&SecretHash("c".to_owned())),
            Some(Matched::Current)
        );
        let offered = Handover::of(Some("c"), Some("n"));
        assert_eq!(offered.accepts(&SecretHash("n".to_owned())), Some(Matched::Next));
        assert_eq!(offered.accepts(&SecretHash("x".to_owned())), None);
        assert_eq!(Handover::of(None, Some("n")).current(), None);
    }
}
