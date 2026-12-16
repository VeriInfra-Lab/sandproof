//! Direct Lua `scripts::CAS` strict `+1` revision contract regressions,
//! matching `Proofs.Contracts.CenterStore.RedisCasAtomicContract` without
//! `tonumber(revision)` (preserving full 64-bit decimal precision past 2^53).
use super::*;

fn eval_cas(
    connection: &mut redis::Connection,
    expected_rev: &str,
    next_rev: &str,
    next_payload: &str,
    old_payload: &str,
) -> i64 {
    redis::cmd("EVAL")
        .arg(sandproof_center_store::CAS_SCRIPT_FOR_TESTS)
        .arg(1)
        .arg(KEY)
        .arg(deployment().as_str())
        .arg("1")
        .arg(expected_rev)
        .arg(next_rev)
        .arg(next_payload)
        .arg(4096usize)
        .arg(old_payload)
        .query(connection)
        .unwrap()
}

fn stored_type(connection: &mut redis::Connection) -> String {
    let value: redis::Value = redis::cmd("TYPE").arg(KEY).query(connection).unwrap();
    match value {
        redis::Value::SimpleString(kind) => kind,
        other => panic!("unexpected TYPE value: {other:?}"),
    }
}

fn stored_field(connection: &mut redis::Connection, field: &str) -> String {
    redis::cmd("HGET")
        .arg(KEY)
        .arg(field)
        .query(connection)
        .unwrap()
}

#[test]
fn lua_cas_create_requires_exact_revision_one_and_rejects_malformed_values() {
    let fixture = Engine::new();
    let mut connection = connect(fixture.address);

    for bad_initial in [
        "",
        "0",
        "01",
        "2",
        "-1",
        "1.0",
        "abc",
        "18446744073709551615",
        "18446744073709551616",
    ] {
        assert_eq!(
            eval_cas(&mut connection, "", bad_initial, "p1", ""),
            3,
            "create with initial revision {bad_initial:?} must fail with 3"
        );
        assert_eq!(stored_type(&mut connection), "none");
    }

    assert_eq!(eval_cas(&mut connection, "", "1", "p1", ""), 0);
    assert_eq!(stored_field(&mut connection, "revision"), "1");
    assert_eq!(stored_field(&mut connection, "payload"), "p1");

    // Duplicate create with valid initial revision still returns 2 (AlreadyInitialized).
    assert_eq!(eval_cas(&mut connection, "", "1", "p2", ""), 2);
    // Duplicate create with invalid initial revision returns 3 (InvalidRecord).
    assert_eq!(eval_cas(&mut connection, "", "2", "p2", ""), 3);
    assert_eq!(stored_field(&mut connection, "revision"), "1");
    assert_eq!(stored_field(&mut connection, "payload"), "p1");
}

#[test]
fn lua_cas_update_enforces_exact_plus_one_and_rejects_skip_dup_rollback() {
    let fixture = Engine::new();
    let mut connection = connect(fixture.address);

    assert_eq!(eval_cas(&mut connection, "", "1", "p1", ""), 0);
    // Normal +1 update and unchanged-payload reaffirm +1 update.
    assert_eq!(eval_cas(&mut connection, "1", "2", "p2", "p1"), 0);
    assert_eq!(eval_cas(&mut connection, "2", "3", "p2", "p2"), 0);
    assert_eq!(stored_field(&mut connection, "revision"), "3");

    // Reject skip (+2), duplicate (+0), rollback (-1), leading zero, non-digit without mutating.
    for (exp, next, label) in [
        ("3", "5", "skip +2"),
        ("3", "3", "duplicate +0"),
        ("3", "2", "rollback -1"),
        ("3", "04", "leading zero next"),
        ("03", "4", "leading zero expected"),
        ("3", "4a", "non-digit next"),
        ("3a", "4", "non-digit expected"),
        ("0", "1", "zero expected"),
        ("3", "", "empty next"),
    ] {
        assert_eq!(
            eval_cas(&mut connection, exp, next, "p_bad", "p2"),
            3,
            "update ({label}: {exp:?} -> {next:?}) must return 3"
        );
        assert_eq!(stored_field(&mut connection, "revision"), "3");
        assert_eq!(stored_field(&mut connection, "payload"), "p2");
    }

    // Valid +1 on stale expected revision still returns 4 (Conflict).
    assert_eq!(eval_cas(&mut connection, "2", "3", "p_stale", "p2"), 4);
    assert_eq!(stored_field(&mut connection, "revision"), "3");
}

#[test]
fn lua_cas_update_preserves_large_u64_decimal_carries_and_rejects_u64_max_overflow() {
    let fixture = Engine::new();
    let mut connection = connect(fixture.address);

    assert_eq!(eval_cas(&mut connection, "", "1", "p1", ""), 0);

    // Large u64 past IEEE-754 double exact integer limit (2^53 = 9007199254740992)
    // with multi-digit decimal carry: 9007199254740999 -> 9007199254741000.
    let _: i64 = redis::cmd("HSET")
        .arg(KEY)
        .arg("revision")
        .arg("9007199254740999")
        .query(&mut connection)
        .unwrap();
    for bad_next in ["9007199254741001", "9007199254740999", "9007199254740998"] {
        assert_eq!(
            eval_cas(&mut connection, "9007199254740999", bad_next, "p_bad", "p1"),
            3
        );
    }
    assert_eq!(
        eval_cas(
            &mut connection,
            "9007199254740999",
            "9007199254741000",
            "p_big",
            "p1"
        ),
        0
    );
    assert_eq!(
        stored_field(&mut connection, "revision"),
        "9007199254741000"
    );
    assert_eq!(stored_field(&mut connection, "payload"), "p_big");

    // Exact u64::MAX boundary: (u64::MAX - 1) -> u64::MAX succeeds; u64::MAX + 1 overflows -> 3.
    let u64_max_minus_1 = (u64::MAX - 1).to_string();
    let u64_max = u64::MAX.to_string();
    let _: i64 = redis::cmd("HSET")
        .arg(KEY)
        .arg("revision")
        .arg(&u64_max_minus_1)
        .query(&mut connection)
        .unwrap();
    assert_eq!(
        eval_cas(
            &mut connection,
            &u64_max_minus_1,
            &u64_max,
            "p_max",
            "p_big"
        ),
        0
    );
    assert_eq!(stored_field(&mut connection, "revision"), u64_max);
    for overflow_next in ["18446744073709551616", "0", "1", &u64_max] {
        assert_eq!(
            eval_cas(&mut connection, &u64_max, overflow_next, "p_ovf", "p_max"),
            3
        );
    }
    assert_eq!(stored_field(&mut connection, "revision"), u64_max);
    assert_eq!(stored_field(&mut connection, "payload"), "p_max");
}
