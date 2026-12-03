#![allow(clippy::unwrap_used)]

use azuniverse_faults::{
    Action, FaultSpec, Faults, FaultsError, MAX_DELAY_MS, MAX_RETRY_AFTER_SECS, MAX_RULES,
    MatchedAction, Outcome, RuleError, RuleSpec, SavedRules,
};

fn delay(delay_ms: u64) -> RuleSpec {
    RuleSpec {
        delay_ms,
        ..RuleSpec::default()
    }
}

fn take(faults: &Faults) -> Option<MatchedAction> {
    faults.take_match("demo-api", "GET", "/v1/sample").unwrap()
}

#[test]
fn fifo_scopes_and_expiry_preserve_the_next_active_rule() {
    let faults = Faults::new(0);
    assert_eq!(take(&faults), None);
    let scoped = faults
        .add(RuleSpec {
            service: Some(" Demo-API ".into()),
            method: Some(" get ".into()),
            path_prefix: Some("/v1/".into()),
            remaining: Some(2),
            status: Some(503),
            retry_after_secs: Some(2),
            delay_ms: 10,
            ..RuleSpec::default()
        })
        .unwrap();
    for (service, method, path) in [
        ("other", "GET", "/v1/sample"),
        ("demo-api", "POST", "/v1/sample"),
        ("demo-api", "get", "/v1/sample"),
        ("demo-api", "GET", "/V1/sample"),
    ] {
        assert_eq!(faults.take_match(service, method, path).unwrap(), None);
    }

    let fallback = faults.add(delay(20)).unwrap();
    let expected = MatchedAction {
        rule_id: scoped,
        action: Action {
            delay_ms: 10,
            outcome: Outcome::Respond(FaultSpec {
                status: 503,
                error_code: "ServerBusy".into(),
                message: "The server is busy.".into(),
                retry_after_secs: Some(2),
            }),
        },
    };
    assert_eq!(
        faults.take_match("DEMO-API", "GET", "/v1/sample").unwrap(),
        Some(expected.clone())
    );
    assert_eq!(faults.snapshot().unwrap().rules[0].rule.remaining, Some(1));
    assert_eq!(take(&faults), Some(expected));
    assert!(!faults.remove(scoped).unwrap());
    assert_eq!(
        take(&faults),
        Some(MatchedAction {
            rule_id: fallback,
            action: Action {
                delay_ms: 20,
                outcome: Outcome::Continue
            },
        })
    );
    assert!(faults.remove(fallback).unwrap());
    assert_eq!(take(&faults), None);
}

#[test]
fn full_capacity_rejects_without_evicting_or_reusing_rule_ids() {
    let faults = Faults::new(42);
    for id in 1..=MAX_RULES as u64 {
        assert_eq!(faults.add(delay(id)), Ok(id));
    }
    assert_eq!(faults.add(delay(1)), Err(FaultsError::CapacityExceeded));
    assert_eq!(take(&faults).unwrap().rule_id, 1);
    assert!(faults.remove(1).unwrap());
    assert_eq!(faults.add(delay(1)), Ok(MAX_RULES as u64 + 1));
    assert_eq!(take(&faults).unwrap().rule_id, 2);
    faults.clear().unwrap();
    assert_eq!(take(&faults), None);
    assert_eq!(faults.add(delay(1)), Ok(MAX_RULES as u64 + 2));
}

#[test]
fn action_limits_accept_the_exact_values_and_keep_reset_distinct() {
    let faults = Faults::new(1);
    let rule_id = faults
        .add(RuleSpec {
            delay_ms: MAX_DELAY_MS,
            reset: true,
            remaining: Some(1),
            ..RuleSpec::default()
        })
        .unwrap();
    assert_eq!(
        take(&faults),
        Some(MatchedAction {
            rule_id,
            action: Action {
                delay_ms: MAX_DELAY_MS,
                outcome: Outcome::ResetConnection
            },
        })
    );
    let error_code = "A".repeat(64);
    let message = "\u{e9}".repeat(256);
    for status in [400, 599] {
        faults
            .add(RuleSpec {
                path_prefix: Some(format!("/v1/{}", "x".repeat(1020))),
                status: Some(status),
                error_code: Some(error_code.clone()),
                message: Some(message.clone()),
                retry_after_secs: Some(MAX_RETRY_AFTER_SECS),
                remaining: Some(1),
                ..RuleSpec::default()
            })
            .unwrap();
        let hit = faults
            .take_match("demo-api", "GET", &format!("/v1/{}", "x".repeat(1021)))
            .unwrap()
            .unwrap();
        assert_eq!(
            hit.action.outcome,
            Outcome::Respond(FaultSpec {
                error_code: error_code.clone(),
                message: message.clone(),
                status,
                retry_after_secs: Some(MAX_RETRY_AFTER_SECS),
            })
        );
    }
}

#[test]
fn invalid_rules_are_rejected_without_changing_live_state() {
    let faults = Faults::new(0);
    let original = faults.snapshot().unwrap();
    for (rule, error) in [
        (RuleSpec::default(), RuleError::MissingAction),
        (delay(MAX_DELAY_MS + 1), RuleError::DelayTooLong),
        (
            RuleSpec {
                remaining: Some(0),
                ..delay(1)
            },
            RuleError::ZeroRemaining,
        ),
        (
            RuleSpec {
                percent: Some(101),
                ..delay(1)
            },
            RuleError::InvalidPercent,
        ),
        (
            RuleSpec {
                status: Some(399),
                ..delay(1)
            },
            RuleError::InvalidStatus,
        ),
        (
            RuleSpec {
                status: Some(600),
                ..delay(1)
            },
            RuleError::InvalidStatus,
        ),
        (
            RuleSpec {
                reset: true,
                status: Some(500),
                ..delay(1)
            },
            RuleError::ResetWithStatus,
        ),
        (
            RuleSpec {
                retry_after_secs: Some(1),
                ..delay(1)
            },
            RuleError::ResponseFieldsRequireStatus,
        ),
        (
            RuleSpec {
                status: Some(429),
                retry_after_secs: Some(MAX_RETRY_AFTER_SECS + 1),
                ..delay(1)
            },
            RuleError::RetryAfterTooLong,
        ),
        (
            RuleSpec {
                status: Some(500),
                error_code: Some("A".repeat(65)),
                ..delay(1)
            },
            RuleError::InvalidErrorCode,
        ),
        (
            RuleSpec {
                status: Some(500),
                error_code: Some("Bad\r\nCode".into()),
                ..delay(1)
            },
            RuleError::InvalidErrorCode,
        ),
        (
            RuleSpec {
                status: Some(500),
                message: Some("\u{e9}".repeat(257)),
                ..delay(1)
            },
            RuleError::InvalidMessage,
        ),
        (
            RuleSpec {
                path_prefix: Some(format!("/{}", "x".repeat(1024))),
                ..delay(1)
            },
            RuleError::InvalidPathPrefix,
        ),
        (
            RuleSpec {
                path_prefix: Some("relative".into()),
                ..delay(1)
            },
            RuleError::InvalidPathPrefix,
        ),
        (
            RuleSpec {
                method: Some("GET POST".into()),
                ..delay(1)
            },
            RuleError::InvalidMethod,
        ),
        (
            RuleSpec {
                method: Some("X".repeat(129)),
                ..delay(1)
            },
            RuleError::InvalidMethod,
        ),
        (
            RuleSpec {
                service: Some(" ".into()),
                ..delay(1)
            },
            RuleError::InvalidService,
        ),
        (
            RuleSpec {
                service: Some("s".repeat(129)),
                ..delay(1)
            },
            RuleError::InvalidService,
        ),
    ] {
        assert_eq!(faults.add(rule), Err(FaultsError::InvalidRule(error)));
    }
    assert_eq!(faults.snapshot().unwrap(), original);
}

#[test]
fn seeded_probability_is_reproducible_and_misses_fall_through() {
    let run = |seed| {
        let faults = Faults::new(seed);
        faults
            .add(RuleSpec {
                path_prefix: Some("/out-of-scope".into()),
                percent: Some(37),
                ..delay(1)
            })
            .unwrap();
        let never = faults
            .add(RuleSpec {
                percent: Some(0),
                remaining: Some(1),
                ..delay(2)
            })
            .unwrap();
        let sampled = faults
            .add(RuleSpec {
                percent: Some(37),
                remaining: Some(24),
                ..delay(3)
            })
            .unwrap();
        let always = faults
            .add(RuleSpec {
                percent: Some(100),
                ..delay(4)
            })
            .unwrap();
        let sequence: String = (0..24)
            .map(|_| {
                let id = take(&faults).unwrap().rule_id;
                if id == sampled {
                    'H'
                } else {
                    assert_eq!(id, always);
                    'M'
                }
            })
            .collect();
        let snapshot = faults.snapshot().unwrap();
        assert_eq!(
            snapshot
                .rules
                .iter()
                .find(|r| r.id == never)
                .unwrap()
                .rule
                .remaining,
            Some(1)
        );
        assert_eq!(
            snapshot
                .rules
                .iter()
                .find(|r| r.id == sampled)
                .unwrap()
                .rule
                .remaining,
            Some(24 - sequence.matches('H').count() as u32),
        );
        sequence
    };
    let first = run(42);
    assert_eq!(first, "HMMMMMHHHMHMMMMHMMMHMMHH");
    assert_eq!(run(42), first);
    assert_ne!(run(43), first);
}

#[test]
fn serialized_snapshot_restores_fifo_counts_ids_and_random_stream() {
    let original = Faults::new(4);
    original
        .add(RuleSpec {
            percent: Some(63),
            remaining: Some(4),
            status: Some(500),
            ..delay(9)
        })
        .unwrap();
    original
        .add(RuleSpec {
            reset: true,
            ..RuleSpec::default()
        })
        .unwrap();
    for _ in 0..3 {
        take(&original);
    }
    let checkpoint = original.snapshot().unwrap();
    let encoded = serde_json::to_string(&checkpoint).unwrap();
    let restored = Faults::new(91);
    restored.add(delay(100)).unwrap();
    restored
        .restore(serde_json::from_str(&encoded).unwrap())
        .unwrap();
    assert_eq!(restored.snapshot().unwrap(), checkpoint);
    for _ in 0..50 {
        assert_eq!(take(&restored), take(&original));
    }
    assert_eq!(restored.snapshot().unwrap(), original.snapshot().unwrap());
    assert_eq!(restored.add(delay(1)), Ok(3));
}

#[test]
fn invalid_snapshot_is_atomic_and_id_exhaustion_does_not_wrap() {
    let faults = Faults::new(0);
    faults.add(delay(1)).unwrap();
    faults.add(delay(2)).unwrap();
    let checkpoint = faults.snapshot().unwrap();
    for id in [0, 1, 3] {
        let mut invalid = checkpoint.clone();
        invalid.rules[1].id = id;
        assert_eq!(
            faults.restore(invalid),
            Err(FaultsError::InvalidSavedRuleId)
        );
        assert_eq!(faults.snapshot().unwrap(), checkpoint);
    }
    let mut invalid = checkpoint.clone();
    invalid.rules[1].rule.remaining = Some(0);
    assert_eq!(
        faults.restore(invalid),
        Err(FaultsError::InvalidRule(RuleError::ZeroRemaining))
    );
    let oversized = SavedRules {
        rules: vec![checkpoint.rules[0].clone(); MAX_RULES + 1],
        ..checkpoint.clone()
    };
    assert_eq!(
        faults.restore(oversized),
        Err(FaultsError::CapacityExceeded)
    );
    assert_eq!(faults.snapshot().unwrap(), checkpoint);
    faults
        .restore(SavedRules {
            next_id: u64::MAX,
            ..checkpoint
        })
        .unwrap();
    assert_eq!(faults.add(delay(1)), Err(FaultsError::RuleIdExhausted));
    assert_eq!(take(&faults).unwrap().rule_id, 1);
}

#[test]
fn concurrent_callers_cannot_exceed_a_rules_hit_budget() {
    let faults = Faults::new(0);
    faults
        .add(RuleSpec {
            remaining: Some(15),
            ..delay(1)
        })
        .unwrap();
    let hits = std::thread::scope(|scope| {
        let mut workers = Vec::new();
        for _ in 0..4 {
            workers.push(scope.spawn(|| (0..10).filter(|_| take(&faults).is_some()).count()));
        }
        workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .sum::<usize>()
    });
    assert_eq!(hits, 15);
    assert_eq!(take(&faults), None);
}
