use time::OffsetDateTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Provisional { until: OffsetDateTime },
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Ok,
    Grace {
        breach_at: OffsetDateTime,
        deadline: OffsetDateTime,
    },
    Denied,
}

#[derive(Debug, Clone, Copy)]
pub enum Input {
    /// A fresh measurement: usage against the limit (`None` = unlimited).
    Evaluated {
        usage: i64,
        limit: Option<i64>,
        at: OffsetDateTime,
    },
    DeadlinePassed {
        at: OffsetDateTime,
    },
    /// An operator confirms while the breach still holds; resolves grace or
    /// denial favourably regardless of usage.
    Waived,
}

/// A side effect the application must carry out; the application decides
/// what confirm and forfeit mean.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    Confirm,
    Forfeit,
}

/// How a breach resolves over time. `on_breach` receives both the breach and
/// detection times so a deadline can be computed (e.g.
/// `max(breach + 48h, detection + 12h)`), not just a constant.
pub trait Policy {
    fn on_breach(&self, breach_at: OffsetDateTime, detected_at: OffsetDateTime) -> Grace;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grace {
    /// Escrow: a window until the deadline.
    Until(OffsetDateTime),
    /// Hard quota (`Duration::ZERO`): deny immediately, no grace.
    Immediate,
    /// Soft limit (`None`): never forfeits — allow and alert.
    Never,
}

/// A fixed-duration grace policy. `duration == 0` → hard; use
/// [`SoftPolicy`] for soft.
pub struct GracePolicy {
    pub duration: time::Duration,
}

impl Policy for GracePolicy {
    fn on_breach(&self, breach_at: OffsetDateTime, _detected_at: OffsetDateTime) -> Grace {
        if self.duration.is_zero() {
            Grace::Immediate
        } else {
            Grace::Until(breach_at + self.duration)
        }
    }
}

/// Never denies — soft limit / usage alerting.
pub struct SoftPolicy;
impl Policy for SoftPolicy {
    fn on_breach(&self, _b: OffsetDateTime, _d: OffsetDateTime) -> Grace {
        Grace::Never
    }
}

fn within(usage: i64, limit: Option<i64>) -> bool {
    match limit {
        None => true,
        Some(l) => usage <= l,
    }
}

/// Pure and idempotent per input.
pub fn step(state: State, input: Input, policy: &impl Policy) -> (State, Vec<Effect>) {
    match input {
        Input::Evaluated { usage, limit, at } => {
            if within(usage, limit) {
                // Breach cleared, for any reason (limit raised, usage dropped,
                // period rolled over) — grace resolves favourably.
                match state {
                    State::Grace { .. } => (State::Ok, vec![Effect::Confirm]),
                    State::Denied => (State::Ok, vec![]), // reopened
                    State::Ok => (State::Ok, vec![]),
                }
            } else {
                match state {
                    State::Ok => match policy.on_breach(at, at) {
                        Grace::Until(deadline) => (
                            State::Grace {
                                breach_at: at,
                                deadline,
                            },
                            vec![],
                        ),
                        Grace::Immediate => (State::Denied, vec![Effect::Forfeit]),
                        Grace::Never => (State::Ok, vec![]),
                    },
                    // Already in grace or denied: a fresh over-limit reading
                    // doesn't restart the clock or re-forfeit.
                    other => (other, vec![]),
                }
            }
        }
        Input::DeadlinePassed { at } => match state {
            State::Grace { deadline, .. } if at >= deadline => {
                (State::Denied, vec![Effect::Forfeit])
            }
            other => (other, vec![]),
        },
        Input::Waived => match state {
            State::Grace { .. } | State::Denied => (State::Ok, vec![Effect::Confirm]),
            State::Ok => (State::Ok, vec![]),
        },
    }
}

pub fn decision(state: State) -> Decision {
    match state {
        State::Ok => Decision::Allow,
        State::Grace { deadline, .. } => Decision::Provisional { until: deadline },
        State::Denied => Decision::Deny,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::Duration;

    fn t(secs: i64) -> OffsetDateTime {
        OffsetDateTime::UNIX_EPOCH + Duration::seconds(secs)
    }

    #[test]
    fn within_limit_stays_ok() {
        let p = GracePolicy {
            duration: Duration::hours(48),
        };
        let (s, e) = step(
            State::Ok,
            Input::Evaluated {
                usage: 5,
                limit: Some(10),
                at: t(0),
            },
            &p,
        );
        assert_eq!(s, State::Ok);
        assert!(e.is_empty());
    }

    #[test]
    fn breach_opens_grace_then_forfeits_at_deadline() {
        let p = GracePolicy {
            duration: Duration::seconds(100),
        };
        let (s, e) = step(
            State::Ok,
            Input::Evaluated {
                usage: 11,
                limit: Some(10),
                at: t(0),
            },
            &p,
        );
        assert!(matches!(s, State::Grace { .. }));
        assert!(e.is_empty());
        assert!(matches!(decision(s), Decision::Provisional { .. }));

        let (s2, _) = step(s, Input::DeadlinePassed { at: t(50) }, &p);
        assert!(matches!(s2, State::Grace { .. }));

        let (s3, e3) = step(s, Input::DeadlinePassed { at: t(100) }, &p);
        assert_eq!(s3, State::Denied);
        assert_eq!(e3, vec![Effect::Forfeit]);
        assert_eq!(decision(s3), Decision::Deny);
    }

    #[test]
    fn breach_clearing_confirms_and_reopens() {
        let p = GracePolicy {
            duration: Duration::seconds(100),
        };
        let grace = State::Grace {
            breach_at: t(0),
            deadline: t(100),
        };
        let (s, e) = step(
            grace,
            Input::Evaluated {
                usage: 5,
                limit: Some(10),
                at: t(20),
            },
            &p,
        );
        assert_eq!(s, State::Ok);
        assert_eq!(e, vec![Effect::Confirm]);

        // Denied reopens cleanly (no effect) when usage drops.
        let (s2, e2) = step(
            State::Denied,
            Input::Evaluated {
                usage: 5,
                limit: Some(10),
                at: t(30),
            },
            &p,
        );
        assert_eq!(s2, State::Ok);
        assert!(e2.is_empty());
    }

    #[test]
    fn hard_quota_denies_immediately() {
        let p = GracePolicy {
            duration: Duration::ZERO,
        };
        let (s, e) = step(
            State::Ok,
            Input::Evaluated {
                usage: 11,
                limit: Some(10),
                at: t(0),
            },
            &p,
        );
        assert_eq!(s, State::Denied);
        assert_eq!(e, vec![Effect::Forfeit]);
    }

    #[test]
    fn soft_limit_never_denies() {
        let (s, e) = step(
            State::Ok,
            Input::Evaluated {
                usage: 999,
                limit: Some(10),
                at: t(0),
            },
            &SoftPolicy,
        );
        assert_eq!(s, State::Ok);
        assert!(e.is_empty());
    }

    #[test]
    fn unlimited_is_always_ok() {
        let p = GracePolicy {
            duration: Duration::hours(1),
        };
        let (s, _) = step(
            State::Ok,
            Input::Evaluated {
                usage: 10_000,
                limit: None,
                at: t(0),
            },
            &p,
        );
        assert_eq!(s, State::Ok);
    }

    #[test]
    fn operator_waive_blesses_while_still_breaching() {
        let p = GracePolicy {
            duration: Duration::seconds(100),
        };
        let grace = State::Grace {
            breach_at: t(0),
            deadline: t(100),
        };
        let (s, e) = step(grace, Input::Waived, &p);
        assert_eq!(s, State::Ok);
        assert_eq!(e, vec![Effect::Confirm]);
    }
}
