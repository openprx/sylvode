use super::*;

/// What the socket produced next: a control frame, or the server hanging up.
#[derive(Debug)]
enum Received {
    Frame(Box<Frame>),
    Closed(Option<u16>),
    /// The server hung up and the kernel reported a reset before the close frame could be
    /// read: the loopback socket was torn down with data still in flight. It proves the
    /// connection ended, not with which close code.
    Reset,
}

async fn recv_frame_or_close(ws: &mut WsStream) -> Received {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("something arrives before the timeout");
        let Some(message) = message else {
            return Received::Closed(None);
        };
        let message = match message {
            Ok(message) => message,
            Err(tokio_tungstenite::tungstenite::Error::Io(error))
                if error.kind() == std::io::ErrorKind::ConnectionReset =>
            {
                return Received::Reset;
            }
            Err(tokio_tungstenite::tungstenite::Error::Protocol(
                tokio_tungstenite::tungstenite::error::ProtocolError::ResetWithoutClosingHandshake,
            )) => return Received::Reset,
            Err(error) => panic!("the frame is not a transport error: {error:?}"),
        };
        match message {
            TMessage::Text(text) => {
                return Received::Frame(Box::new(
                    serde_json::from_str(text.as_str()).expect("frame deserializes"),
                ));
            }
            TMessage::Close(frame) => return Received::Closed(frame.map(|frame| frame.code.into())),
            TMessage::Ping(_) | TMessage::Pong(_) => {}
            other => panic!("unexpected frame: {other:?}"),
        }
    }
}

/// One `rejected` frame, unpacked. `update_id` is part of it because it is the only
/// thing tying a rejection back to the write that caused it: the client keeps one pending
/// waiter per `update_id`, and a rejection that arrives without one settles nothing —
/// the write hangs rather than fails.
struct Rejection {
    update_id: Option<Uuid>,
    code: RejectedCode,
    recoverable: bool,
    write_state: crate::flow::collab::frame::WriteState,
    details: Option<serde_json::Value>,
}

fn expect_rejection(received: Received) -> Rejection {
    let Received::Frame(frame) = received else {
        panic!("expected a rejected frame, got {received:?}");
    };
    let Frame::Rejected {
        update_id,
        code,
        recoverable,
        write_state,
        details,
        ..
    } = *frame
    else {
        panic!("expected a rejected frame, got {frame:?}");
    };
    Rejection {
        update_id,
        code,
        recoverable,
        write_state,
        details,
    }
}

/// Bookkeeping for the interleaving
/// `a_rate_limited_update_ends_the_run_like_any_other_answer` builds: how many permanent
/// refusals arrived, how many rate-limited ones separated them, and how many *maximal runs*
/// of permanent refusals that adds up to.
///
/// `groups` is the number that matters: it is exactly what a leaking implementation would
/// have been counting, so `groups >= 3` is the point at which a leak must already have
/// closed the connection.
#[derive(Debug, Default)]
struct Interleaving {
    groups: u32,
    permanent: u32,
    rate_limited: u32,
    in_group: bool,
}

impl Interleaving {
    fn record(&mut self, rejection: Rejection) {
        match rejection.code {
            RejectedCode::ServerRejected => {
                self.permanent += 1;
                self.groups += u32::from(!self.in_group);
                self.in_group = true;
            }
            RejectedCode::LimitExceeded => {
                assert_eq!(
                    rejection.details.expect("limit_exceeded carries details")["limit_kind"],
                    "update_rate",
                    "this test must be tripping the update limiter, not another ceiling"
                );
                self.rate_limited += 1;
                self.in_group = false;
            }
            other => panic!("unexpected rejection while interleaving: {other:?}"),
        }
    }
}

/// The `update_id` a `Frame::Update` carries, so a test can hold onto it and require the
/// rejection to name it back.
fn update_id_of(frame: &Frame) -> Uuid {
    let Frame::Update { update_id, .. } = frame else {
        panic!("not an update frame: {frame:?}");
    };
    *update_id
}

/// **`server_rejected` reaches a WebSocket client, and the session survives it.**
///
/// `error-mapping-v1.md`'s frozen rule is "永远不可能成功的失败，不得报成可重试". A write
/// whose actor has no `users` row violates `business_events.actor_id`'s foreign key —
/// deterministically, identically, forever — and before `server_rejected` existed it
/// arrived here wearing `server_draining{reason:"contention",retry_after_ms}`, telling a
/// compliant client to retry a write that can never land.
///
/// The refusal is produced *naturally*, not by mutating the server: the actor is a real
/// user of this workspace whose row is deleted between `open` and the `update`, which is
/// also a thing that genuinely happens (an account removed while a tab is open).
///
/// The second half is the half that is easy to write as a tautology: "the connection was
/// kept" is not proven by the absence of a close frame, because a socket can be open and
/// useless. It is proven by putting the connection back to work — restoring the actor and
/// committing a real update over the *same* socket, whose `accepted` advances the
/// document's canonical head.
#[tokio::test]
async fn a_deterministic_refusal_arrives_as_server_rejected_and_the_session_survives() {
    let scratch = scratch_or_skip!("server-rejected-wire");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let member_id = seed_second_member(&state, workspace_id).await;
    let token = jwt_for(member_id);
    let addr = spawn_server(state.clone()).await;

    let client_id = "server-rejected-wire-client";
    let ticket = issue_ticket(addr, &token, object_id, document_id, client_id).await;
    let (mut ws, head_seq_before) = open_session(addr, &ticket, client_id, document_id).await;
    let dispatch_before = count_event_dispatch(&state, document_id).await;

    // The actor's row goes away. Nothing else about this connection changes.
    delete_user(&state, member_id).await;

    let update = next_update_frame(&state, document_id).await;
    let sent_update_id = update_id_of(&update);
    send_frame(&mut ws, &update).await;
    let Rejection {
        update_id,
        code,
        recoverable,
        write_state,
        details,
    } = expect_rejection(recv_frame_or_close(&mut ws).await);

    assert_eq!(
        code,
        RejectedCode::ServerRejected,
        "a foreign-key violation can never succeed on a retry; reporting it as {code:?} is the \
         disguise `error-mapping-v1.md` forbids (details={details:?})"
    );
    // Without this the rejection settles nothing: the client keys its pending writes by
    // `update_id`, so a refusal that does not name one leaves the write it refused
    // hanging rather than failing. `Frame::Rejected::update_id` is `Option` because the
    // handshake-phase refusals genuinely have no update to name — which is exactly why a
    // producer that *does* have one and drops it is invisible to the type system.
    assert_eq!(
        update_id,
        Some(sent_update_id),
        "the rejection must name the update it refused, or the client cannot settle it"
    );
    assert!(
        !recoverable,
        "`server_rejected` is recoverable=false by contract, not by circumstance"
    );
    assert_eq!(
        write_state,
        crate::flow::collab::frame::WriteState::NotApplied,
        "the locked phase rolled back before COMMIT, so the client may safely re-encode"
    );
    let details = details.expect("`server_rejected` carries its classification");
    assert_eq!(details["reason"], "deterministic_database_refusal");
    assert_eq!(
        details.as_object().expect("details is an object").len(),
        1,
        "details must not carry the driver's own error text: {details:?}"
    );

    // Nothing was written.
    assert_eq!(read_head_seq(&state, document_id).await, head_seq_before);
    assert_eq!(count_event_dispatch(&state, document_id).await, dispatch_before);

    // The session is not merely un-closed, it is still working: the same socket commits a
    // real update the moment the deterministic cause is gone.
    restore_user(&state, member_id).await;
    let good = next_update_frame(&state, document_id).await;
    send_frame(&mut ws, &good).await;
    let Received::Frame(frame) = recv_frame_or_close(&mut ws).await else {
        panic!("the session must still accept writes after one permanent refusal");
    };
    let Frame::Accepted { head_seq, .. } = *frame else {
        panic!("expected the follow-up update to be accepted, got {frame:?}");
    };
    assert_eq!(
        head_seq,
        head_seq_before + 1,
        "the surviving session must advance the canonical head exactly once"
    );

    scratch.drop_self().await;
}

/// **Three in a row, then 4500 — and not before.**
///
/// `collab-protocol-v1.md`: "**连续 3 次**（与 `invalid_update` 同一模式）才以 **close
/// 4500** 关闭". Both bounds are asserted from the client's side of a real socket: the
/// first two refusals are followed by the *next rejection*, which can only be read if the
/// connection was still there to carry it, and the third is followed by a close whose code
/// is read off the wire rather than off the server's own constant.
#[tokio::test]
async fn three_consecutive_permanent_refusals_close_at_4500_and_two_do_not() {
    let scratch = scratch_or_skip!("server-rejected-streak");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let member_id = seed_second_member(&state, workspace_id).await;
    let token = jwt_for(member_id);
    let addr = spawn_server(state.clone()).await;

    let client_id = "server-rejected-streak-client";
    let ticket = issue_ticket(addr, &token, object_id, document_id, client_id).await;
    let (mut ws, head_seq_before) = open_session(addr, &ticket, client_id, document_id).await;
    delete_user(&state, member_id).await;

    for attempt in 1..=3u32 {
        let update = next_update_frame(&state, document_id).await;
        let sent_update_id = update_id_of(&update);
        send_frame(&mut ws, &update).await;
        let rejection = expect_rejection(recv_frame_or_close(&mut ws).await);
        assert_eq!(
            rejection.code,
            RejectedCode::ServerRejected,
            "refusal {attempt} of 3 must be reported as a permanent refusal"
        );
        assert_eq!(
            rejection.update_id,
            Some(sent_update_id),
            "refusal {attempt} of 3 must name the update it refused"
        );
    }

    // Only now. The two reads above each *required* an open connection to complete, which
    // is what rules out an early close rather than merely failing to observe one.
    let closed = recv_frame_or_close(&mut ws).await;
    let Received::Closed(code) = closed else {
        panic!("the third consecutive permanent refusal must close the connection, got {closed:?}");
    };
    assert_eq!(
        code,
        Some(4500),
        "`collab-protocol-v1.md` freezes 4500 for this close, taken from 5xx semantics"
    );

    assert_eq!(read_head_seq(&state, document_id).await, head_seq_before);

    scratch.drop_self().await;
}

/// **The streak is *consecutive*, proven at every layer that can answer an update.**
///
/// `ServerRejectedStreak::apply` is unit-tested, but which effect each path *produces* is
/// the part with no visible logic. `collab-protocol-v1.md` (2026-09-01) freezes the rule
/// as "每一个**被答复的** `update` 帧" and records what the first implementation got wrong:
/// the paths that answer an update **before it is ever parsed** — over-length, rate
/// limited, unparseable JSON — had no reset line at all, so a run of permanent refusals
/// walked across them and closed a connection the rule says to keep. "缺一行而非写错一行，
/// 所以任何变异都测不出来."
///
/// The implementation answer is structural: every inbound text message now produces one
/// [`StreakEffect`] and reaches `apply` through a single statement, with the *reset* as
/// the default an early return inherits. So the phases below do not have to enumerate
/// every early return — they have to prove the shared default is the reset. Phases 1 and 2
/// exercise it from two layers (post-parse `invalid_update`, pre-parse JSON failure); the
/// last phase exercises the accepted path; phase 3 exercises the write path's own
/// non-permanent rejection. An over-length frame cannot be a phase: the transport ends the
/// connection first.
///
/// Each phase drives the streak to two, breaks it one way, drives it to two again, and
/// then requires the connection to answer a `ping`. With the shared default flipped, the
/// second pair's later refusal is the third in an unbroken run and the server hangs up —
/// so the `pong` cannot arrive.
#[tokio::test]
async fn every_other_update_outcome_breaks_the_streak_on_a_real_connection() {
    let scratch = scratch_or_skip!("server-rejected-reset");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let member_id = seed_second_member(&state, workspace_id).await;
    let token = jwt_for(member_id);
    let addr = spawn_server(state.clone()).await;

    let client_id = "server-rejected-reset-client";
    let ticket = issue_ticket(addr, &token, object_id, document_id, client_id).await;
    let (mut ws, head_seq_before) = open_session(addr, &ticket, client_id, document_id).await;

    async fn refuse_twice(state: &AppState, ws: &mut WsStream, document_id: Uuid, phase: &str) {
        for attempt in 1..=2u32 {
            let update = next_update_frame(state, document_id).await;
            let sent_update_id = update_id_of(&update);
            send_frame(ws, &update).await;
            let rejection = expect_rejection(recv_frame_or_close(ws).await);
            assert_eq!(
                rejection.code,
                RejectedCode::ServerRejected,
                "{phase}: refusal {attempt} must be a permanent refusal"
            );
            assert_eq!(rejection.update_id, Some(sent_update_id), "{phase}: refusal {attempt}");
        }
    }

    /// A `ping`/`pong` round trip the server can only complete while the connection is
    /// open — the assertion that no close was sent, made positively.
    async fn require_still_open(ws: &mut WsStream, phase: &str) {
        let nonce = Uuid::new_v4().to_string();
        send_frame(
            ws,
            &Frame::Ping {
                protocol_version: PROTOCOL_VERSION,
                nonce: nonce.clone(),
            },
        )
        .await;
        let received = recv_frame_or_close(ws).await;
        let Received::Frame(frame) = received else {
            panic!("{phase}: the streak was not reset -- the connection was closed at four scattered refusals");
        };
        let Frame::Pong { nonce: echoed, .. } = *frame else {
            panic!("{phase}: expected a pong, got {frame:?}");
        };
        assert_eq!(echoed, nonce);
    }

    delete_user(&state, member_id).await;
    refuse_twice(&state, &mut ws, document_id, "before an undecodable update").await;

    // Break 1: an update frame that parses, but whose bytes are not base64 ->
    // `invalid_update`, decided inside `handle_client_frame`.
    let mut malformed = next_update_frame(&state, document_id).await;
    if let Frame::Update { ref mut bytes, .. } = malformed {
        "not base64 ***".clone_into(bytes);
    }
    send_frame(&mut ws, &malformed).await;
    assert_eq!(
        expect_rejection(recv_frame_or_close(&mut ws).await).code,
        RejectedCode::InvalidUpdate
    );

    refuse_twice(&state, &mut ws, document_id, "after an undecodable update").await;
    require_still_open(&mut ws, "after an undecodable update").await;

    // Break 2: an update naming a document this connection did not open.
    let mut foreign = next_update_frame(&state, document_id).await;
    if let Frame::Update {
        document_id: ref mut named,
        ..
    } = foreign
    {
        *named = Uuid::new_v4();
    }
    send_frame(&mut ws, &foreign).await;
    assert_eq!(
        expect_rejection(recv_frame_or_close(&mut ws).await).code,
        RejectedCode::InvalidUpdate
    );

    refuse_twice(&state, &mut ws, document_id, "after a foreign document id").await;
    require_still_open(&mut ws, "after a foreign document id").await;

    // Break 3: text that is not JSON at all. Refused *before* the frame is parsed, so
    // this connection never learns whether it was an update — the class
    // `collab-protocol-v1.md` names as having leaked, and the one that shares its
    // statement with the rate-limited update this test cannot reach deterministically
    // (reaching `update_rate` costs 20 admitted updates, each of which would itself
    // resolve the streak long before the limiter fires).
    send_raw_text(&mut ws, "{ this is not a frame".to_string()).await;
    assert_eq!(
        expect_rejection(recv_frame_or_close(&mut ws).await).code,
        RejectedCode::InvalidUpdate
    );

    refuse_twice(&state, &mut ws, document_id, "after unparseable JSON").await;
    require_still_open(&mut ws, "after unparseable JSON").await;

    // A frame past `websocket_frame_bytes_max` is not a phase here: the scope-native upgrade
    // caps the WebSocket message size at the same ceiling, so the transport ends the
    // connection before `handle_client_frame` can answer (see
    // `websocket_frame_bytes_exact_boundary_accepted_plus_one_rejected_zero_side_effects`).
    // The in-handler length refusal is never reached through this route.

    // Break 4: a write that actually lands.
    restore_user(&state, member_id).await;
    let good = next_update_frame(&state, document_id).await;
    send_frame(&mut ws, &good).await;
    let Received::Frame(frame) = recv_frame_or_close(&mut ws).await else {
        panic!("the session must still accept writes after six scattered refusals");
    };
    assert!(
        matches!(*frame, Frame::Accepted { .. }),
        "expected the restored write to be accepted, got {frame:?}"
    );
    assert_eq!(read_head_seq(&state, document_id).await, head_seq_before + 1);

    delete_user(&state, member_id).await;
    refuse_twice(&state, &mut ws, document_id, "after an accepted update").await;
    require_still_open(&mut ws, "after an accepted update").await;

    // A `ping` is the one thing that must NOT break the run
    // (`collab-protocol-v1.md`: "ping 不能当作客户端已恢复的证据"). The streak stands at
    // two here; one more refusal after any number of pings is the third.
    require_still_open(&mut ws, "pings do not reset").await;
    require_still_open(&mut ws, "pings do not reset").await;
    let last = next_update_frame(&state, document_id).await;
    send_frame(&mut ws, &last).await;
    assert_eq!(
        expect_rejection(recv_frame_or_close(&mut ws).await).code,
        RejectedCode::ServerRejected
    );
    let closed = recv_frame_or_close(&mut ws).await;
    match closed {
        Received::Closed(code) => assert_eq!(code, Some(4500)),
        // The server did hang up after the third refusal; only the close frame was lost
        // to the socket teardown.
        Received::Reset => {}
        Received::Frame(frame) => {
            panic!("a ping must not have reset the run: expected the third refusal to close, got {frame:?}");
        }
    }

    scratch.drop_self().await;
}

/// **The path the contract names first, and the only one a test can barely reach: an
/// update refused by the rate limiter.**
///
/// `collab-protocol-v1.md` (2026-09-01) names `update_rate` as the first of the two leaks:
/// the limiter answers the update and returns before the write path ever sees it, so the
/// first implementation carried a run of permanent refusals straight across it.
///
/// Reaching it while a run is standing is genuinely awkward, and the awkwardness is the
/// bug's camouflage: the limiter only fires once ~20 update tokens are spent, and *every*
/// spent token is an answered update that either ends the run or (at the third) closes the
/// connection. The way through is to stop trying to build a run first and instead
/// interleave — drain the bucket with updates that are refused before any database work,
/// then let it trickle back one token at a time so each admitted update is a permanent
/// refusal and the sends behind it are rate-limited.
///
/// The distinguisher is then structural rather than temporal: **three permanent refusals
/// separated by rate-limited ones**. Correct behaviour treats each rate-limited update as
/// the answer it is, so the run restarts and the connection lives. A leak carries the
/// count across them, reaches three, and hangs up — which this test observes as a close
/// where a `rejected` frame was due.
///
/// `collab_updates` is dropped so each admitted update is refused by the very first query
/// of the write path. That is not decoration: a refusal that took a hydrate + isolated
/// apply would spend more than the limiter's 100 ms-per-token refill, and the bucket would
/// never be empty when the next send arrived.
#[tokio::test]
async fn a_rate_limited_update_ends_the_run_like_any_other_answer() {
    let scratch = scratch_or_skip!("server-rejected-ratelimit");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let token = jwt_for(owner_id);
    let addr = spawn_server(state.clone()).await;

    let client_id = "server-rejected-ratelimit-client";
    let ticket = issue_ticket(addr, &token, object_id, document_id, client_id).await;
    let (mut ws, head_seq_before) = open_session(addr, &ticket, client_id, document_id).await;

    // Built up front: constructing one costs a query plus a CRDT export, which is far more
    // wall-clock than the limiter's refill period -- doing it inside the loop would hand
    // the bucket a fresh token before every send.
    const ROUNDS: usize = 8;
    const PER_ROUND: usize = 4;
    let mut prepared = Vec::new();
    for _ in 0..(ROUNDS * PER_ROUND) {
        prepared.push(next_update_frame(&state, document_id).await);
    }
    state
        .db
        .execute_unprepared("DROP TABLE collab_updates CASCADE")
        .await
        .expect("the scratch schema can be broken");

    // Drain the update bucket with frames refused before any database work at all
    // (`update_burst_max` = 20). These are answered `invalid_update`, so the run is zero
    // when the interesting part starts -- the test does not depend on carrying one in.
    let mut drain = next_update_frame(&state, document_id).await;
    if let Frame::Update { ref mut bytes, .. } = drain {
        "not base64 ***".clone_into(bytes);
    }
    for _ in 0..UPDATE_BURST_MAX {
        send_frame(&mut ws, &drain).await;
    }
    for _ in 0..UPDATE_BURST_MAX {
        assert_eq!(
            expect_rejection(recv_frame_or_close(&mut ws).await).code,
            RejectedCode::InvalidUpdate,
            "the bucket drain must be refused before the write path, not by it"
        );
    }

    // Three runs of permanent refusals separated by rate-limited ones is exactly the
    // condition a leaking implementation closes on.
    let mut seen = Interleaving::default();
    let mut sent = 0usize;

    'rounds: for _ in 0..ROUNDS {
        // One token's worth plus a little; enough for roughly one admitted update per
        // round, with the rest of the round's sends finding an empty bucket.
        tokio::time::sleep(Duration::from_millis(120)).await;
        for _ in 0..PER_ROUND {
            send_frame(&mut ws, &prepared[sent]).await;
            sent += 1;
        }
        for _ in 0..PER_ROUND {
            let received = recv_frame_or_close(&mut ws).await;
            assert!(
                matches!(received, Received::Frame(_)),
                "the connection was closed at {seen:?} -- a rate-limited update is an answer, \
                 so it must have ended the run rather than been carried across ({received:?})"
            );
            seen.record(expect_rejection(received));
        }
        if seen.groups >= REPEATED_FAILURE_CLOSE_STREAK {
            break 'rounds;
        }
    }

    // Not a formality: if the interleaving never happened, the assertion above proved
    // nothing and this test must say so rather than pass quietly.
    assert!(
        seen.groups >= REPEATED_FAILURE_CLOSE_STREAK,
        "could not construct the interleaving this test exists to check: {seen:?}"
    );
    assert!(
        seen.rate_limited >= 2,
        "the runs must actually have been separated by the limiter: {seen:?}"
    );

    // Still open, after three runs of permanent refusals that a leak would have closed on.
    let nonce = Uuid::new_v4().to_string();
    send_frame(
        &mut ws,
        &Frame::Ping {
            protocol_version: PROTOCOL_VERSION,
            nonce: nonce.clone(),
        },
    )
    .await;
    let Received::Frame(frame) = recv_frame_or_close(&mut ws).await else {
        panic!("the connection must survive runs that a rate-limited update broke");
    };
    let Frame::Pong { nonce: echoed, .. } = *frame else {
        panic!("expected a pong, got {frame:?}");
    };
    assert_eq!(echoed, nonce);

    assert_eq!(read_head_seq(&state, document_id).await, head_seq_before);

    scratch.drop_self().await;
}

/// **The other way in: a refusal that reaches the surface as an `Err`, not as a decided
/// rejection.**
///
/// `write::accept_update` classifies the failures it recognises and returns them as
/// `Ok(Rejected)`, but a database error raised *outside* the locked phase — on the
/// `update_id` replay lookup, say — propagates through `?` as a plain `ApiError::Database`
/// with no verdict attached. `SQLSTATE` class 42 (a missing relation) is as permanent as
/// class 23, so this path has to make the same call, and it is a genuinely separate line
/// of code from the one the locked phase uses.
///
/// Reproduced by removing `collab_updates` from this scratch database, which is what a
/// half-applied migration looks like from the session's point of view. Three in a row then
/// close at 4500 exactly as the locked-phase refusals do — the streak is a property of the
/// connection, not of which internal path decided the refusal.
#[tokio::test]
async fn a_schema_level_refusal_arriving_as_an_error_is_also_permanent_and_streaks() {
    let scratch = scratch_or_skip!("server-rejected-schema");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let token = jwt_for(owner_id);
    let addr = spawn_server(state.clone()).await;

    let client_id = "server-rejected-schema-client";
    let ticket = issue_ticket(addr, &token, object_id, document_id, client_id).await;
    let (mut ws, head_seq_before) = open_session(addr, &ticket, client_id, document_id).await;

    // Built while the table still exists; the update itself is perfectly valid.
    let mut updates = Vec::new();
    for _ in 0..3u32 {
        updates.push(next_update_frame(&state, document_id).await);
    }
    state
        .db
        .execute_unprepared("DROP TABLE collab_updates CASCADE")
        .await
        .expect("the scratch schema can be broken");

    for (attempt, update) in updates.iter().enumerate() {
        let sent_update_id = update_id_of(update);
        send_frame(&mut ws, update).await;
        let Rejection {
            update_id,
            code,
            recoverable,
            write_state,
            details,
        } = expect_rejection(recv_frame_or_close(&mut ws).await);
        assert_eq!(
            code,
            RejectedCode::ServerRejected,
            "a missing relation cannot be fixed by retrying; refusal {} was reported as {code:?}",
            attempt + 1
        );
        assert_eq!(
            update_id,
            Some(sent_update_id),
            "the `Err` path must name the update it refused too"
        );
        assert!(!recoverable);
        assert_eq!(write_state, crate::flow::collab::frame::WriteState::NotApplied);
        assert_eq!(
            details.expect("carries its classification")["reason"],
            "deterministic_database_refusal"
        );
    }

    let closed = recv_frame_or_close(&mut ws).await;
    let Received::Closed(code) = closed else {
        panic!("three consecutive permanent refusals must close the connection, got {closed:?}");
    };
    assert_eq!(code, Some(4500));

    assert_eq!(read_head_seq(&state, document_id).await, head_seq_before);

    scratch.drop_self().await;
}

/// **The regression this change is most likely to cause: transient contention misread as
/// permanent.**
///
/// A real writer holding `FOR UPDATE` on this workspace's `flow_workspace_settings` row
/// blocks the locked phase's `authz_epoch` `FOR SHARE` fence until `lock_timeout`
/// (`document_lock_wait_ms_max` = 100 ms) cancels it — `SQLSTATE` `55P03`, which
/// `error::classify_sqlstate` classifies as transient, and which the bounded-rebase loop
/// spends `MAX_REBASE_ATTEMPTS` on before reporting recoverable
/// `server_draining{contention}`.
///
/// That is exactly the shape a too-eager `server_rejected` would swallow: a lock timeout
/// is a database error raised inside the same locked phase as the constraint violation,
/// distinguishable *only* by `SQLSTATE`. Reported as permanent it would tell the client to
/// discard a write that the very next attempt accepts — which the second half of this test
/// then performs, over the same socket, to show the write was never impossible at all.
#[tokio::test]
async fn a_genuine_lock_timeout_stays_retryable_contention_and_is_never_server_rejected() {
    use sea_orm::TransactionTrait;

    let scratch = scratch_or_skip!("server-rejected-contention");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let token = jwt_for(owner_id);
    let addr = spawn_server(state.clone()).await;

    let client_id = "server-rejected-contention-client";
    let ticket = issue_ticket(addr, &token, object_id, document_id, client_id).await;
    let (mut ws, head_seq_before) = open_session(addr, &ticket, client_id, document_id).await;

    // A second, genuinely concurrent writer holds the row the epoch fence must read.
    let blocker = state.db.begin().await.expect("blocking transaction opens");
    blocker
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT authz_epoch FROM flow_workspace_settings WHERE workspace_id = $1 FOR UPDATE",
            vec![workspace_id.into()],
        ))
        .await
        .expect("the blocking lock is taken");

    let update = next_update_frame(&state, document_id).await;
    let sent_update_id = update_id_of(&update);
    send_frame(&mut ws, &update).await;
    let Rejection {
        update_id,
        code,
        recoverable,
        write_state,
        details,
    } = expect_rejection(recv_frame_or_close(&mut ws).await);

    assert_eq!(
        update_id,
        Some(sent_update_id),
        "a contention rejection must name its update as well"
    );
    assert_ne!(
        code,
        RejectedCode::ServerRejected,
        "a lock timeout is transient; calling it permanent discards a write that would land \
         (details={details:?})"
    );
    assert_eq!(code, RejectedCode::ServerDraining);
    assert!(recoverable, "contention is retryable by contract");
    assert_eq!(write_state, crate::flow::collab::frame::WriteState::NotApplied);
    let details = details.expect("`server_draining` must carry its required reason");
    assert_eq!(details["reason"], "contention");
    assert!(
        details["retry_after_ms"].is_number(),
        "the contention discriminator carries retry advice: {details:?}"
    );

    assert_eq!(read_head_seq(&state, document_id).await, head_seq_before);

    // The proof that it really was transient: with the blocker gone, the same socket
    // commits the same kind of write.
    blocker.rollback().await.expect("the blocking transaction rolls back");
    let retry = next_update_frame(&state, document_id).await;
    send_frame(&mut ws, &retry).await;
    let Received::Frame(frame) = recv_frame_or_close(&mut ws).await else {
        panic!("the retry of a contended write must be accepted once the contention clears");
    };
    let Frame::Accepted { head_seq, .. } = *frame else {
        panic!("expected the retry to be accepted, got {frame:?}");
    };
    assert_eq!(head_seq, head_seq_before + 1);

    scratch.drop_self().await;
}

// -------------------------------------------------------------------------------------
// `apply_busy`: a load refusal of the isolated window, retryable, with its retry mode
// -------------------------------------------------------------------------------------

fn observed_worker(
    cpu_us: Option<u64>,
    decision: Option<collab_core::isolation::wire::WindowDecision>,
) -> collab_core::isolation::WorkerObservation {
    collab_core::isolation::WorkerObservation {
        metered_wall_us: Some(100_000),
        metered_cpu_us: cpu_us,
        setup_cpu_us: None,
        setup_wall_us: None,
        decision,
        setup_guard: None,
    }
}

/// A CPU kill after the check decided the update was not sequential (answered `rebase`).
fn scripted_needs_sequential() -> crate::flow::collab::write::scripted_attempts::Scripted {
    use collab_core::isolation::wire::WindowDecision;
    use collab_core::window_check::FallbackReason;
    crate::flow::collab::write::scripted_attempts::Scripted::Refuse(
        collab_core::isolation::IsolatedApplyError::CpuCeiling,
        observed_worker(
            Some(52_000),
            Some(WindowDecision::Fallback(FallbackReason::NotSequential)),
        ),
    )
}

/// A wall kill of a worker that had barely any CPU (answered `resend`).
fn scripted_starved() -> crate::flow::collab::write::scripted_attempts::Scripted {
    crate::flow::collab::write::scripted_attempts::Scripted::Refuse(
        collab_core::isolation::IsolatedApplyError::WallCeiling,
        observed_worker(Some(3_000), None),
    )
}

/// **Both retry modes reach a WebSocket client in the shape it was built against, and
/// neither ends the session.**
///
/// `rejected{server_draining, recoverable, not_applied, update_id, details{reason:
/// "apply_busy", retry_after_ms, retry_mode, cause}}`: the frame is serialised and read back
/// as JSON, field by field. Four of them in a row (more than the `server_rejected` streak
/// that closes a connection) leave the socket open, and a real write on it is accepted
/// afterwards.
#[tokio::test]
async fn apply_busy_reaches_a_websocket_client_in_both_retry_modes_and_the_session_survives() {
    let _incremental = crate::config::test_support::enable_incremental_window();
    use crate::flow::collab::write::scripted_attempts::{self, Scripted};

    let scratch = scratch_or_skip!("apply-busy-modes");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let token = jwt_for(owner_id);
    let addr = spawn_server(state.clone()).await;
    let client_id = "apply-busy-modes-client";
    let ticket = issue_ticket(addr, &token, object_id, document_id, client_id).await;
    let (mut ws, head_seq_before) = open_session(addr, &ticket, client_id, document_id).await;

    scripted_attempts::enable(
        document_id,
        vec![
            scripted_needs_sequential(),
            scripted_starved(),
            scripted_needs_sequential(),
            scripted_starved(),
            Scripted::InProcess,
        ],
    );
    let expected = [
        ("rebase", 0, "needs_sequential"),
        ("resend", 250, "cpu_starved"),
        ("rebase", 0, "needs_sequential"),
        ("resend", 250, "cpu_starved"),
    ];
    for (mode, after, cause) in expected {
        let update = next_update_frame(&state, document_id).await;
        let sent_update_id = update_id_of(&update);
        send_frame(&mut ws, &update).await;
        let Received::Frame(frame) = recv_frame_or_close(&mut ws).await else {
            panic!("a busy answer keeps the connection open ({cause})");
        };
        let wire = serde_json::to_value(&*frame).expect("the frame serialises");
        assert_eq!(wire["type"], "rejected");
        assert_eq!(wire["protocol_version"], 1);
        assert_eq!(wire["document_id"], document_id.to_string());
        assert_eq!(wire["update_id"], sent_update_id.to_string());
        assert_eq!(wire["code"], "server_draining");
        assert_eq!(wire["recoverable"], true);
        assert_eq!(wire["write_state"], "not_applied");
        assert_eq!(
            wire["details"],
            serde_json::json!({
                "reason": "apply_busy",
                "retry_after_ms": after,
                "retry_mode": mode,
                "cause": cause,
            })
        );
    }
    assert_eq!(read_head_seq(&state, document_id).await, head_seq_before);

    let update = next_update_frame(&state, document_id).await;
    send_frame(&mut ws, &update).await;
    let Received::Frame(frame) = recv_frame_or_close(&mut ws).await else {
        panic!("the session survives four busy answers");
    };
    let Frame::Accepted { head_seq, .. } = *frame else {
        panic!("a write after the busy answers is accepted, got {frame:?}");
    };
    assert_eq!(head_seq, head_seq_before + 1);
    scratch.drop_self().await;
}

/// A busy update sent again under the same `update_id` is committed once; sent yet again it
/// answers the original receipt.
#[tokio::test]
async fn a_busy_update_resent_under_the_same_update_id_commits_once_over_the_socket() {
    let _incremental = crate::config::test_support::enable_incremental_window();
    use crate::flow::collab::write::scripted_attempts;

    let scratch = scratch_or_skip!("apply-busy-resend");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let token = jwt_for(owner_id);
    let addr = spawn_server(state.clone()).await;
    let client_id = "apply-busy-resend-client";
    let ticket = issue_ticket(addr, &token, object_id, document_id, client_id).await;
    let (mut ws, head_seq_before) = open_session(addr, &ticket, client_id, document_id).await;

    scripted_attempts::enable(document_id, vec![scripted_starved()]);
    let update = next_update_frame(&state, document_id).await;
    let sent_update_id = update_id_of(&update);
    send_frame(&mut ws, &update).await;
    let busy = expect_rejection(recv_frame_or_close(&mut ws).await);
    assert_eq!(busy.update_id, Some(sent_update_id));
    assert_eq!(busy.details.expect("details")["retry_mode"], "resend");

    for resend in 1..=2 {
        send_frame(&mut ws, &update).await;
        let Received::Frame(frame) = recv_frame_or_close(&mut ws).await else {
            panic!("the resend {resend} is answered");
        };
        let Frame::Accepted {
            head_seq, update_id, ..
        } = *frame
        else {
            panic!("the resend {resend} is accepted, got {frame:?}");
        };
        assert_eq!(update_id, sent_update_id);
        assert_eq!(head_seq, head_seq_before + 1, "resend {resend}");
    }
    assert_eq!(read_head_seq(&state, document_id).await, head_seq_before + 1);
    scratch.drop_self().await;
}

/// The content limit and the defects keep their permanent answers on the socket, and a
/// divergence is `server_rejected{window_divergence}` (it used to reach the client as the
/// retryable `contention`).
#[tokio::test]
async fn content_limits_and_defects_stay_permanent_on_the_socket() {
    let _incremental = crate::config::test_support::enable_incremental_window();
    use crate::flow::collab::write::scripted_attempts::{self, Scripted};
    use collab_core::isolation::wire::WindowDecision;
    use collab_core::isolation::{HostFailure, HostFailureKind, IsolatedApplyError};
    use collab_core::window_check::{FallbackReason, WindowReport};

    let scratch = scratch_or_skip!("apply-busy-permanent");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let token = jwt_for(owner_id);
    let addr = spawn_server(state.clone()).await;
    let client_id = "apply-busy-permanent-client";
    let ticket = issue_ticket(addr, &token, object_id, document_id, client_id).await;
    let (mut ws, head_seq_before) = open_session(addr, &ticket, client_id, document_id).await;

    let bad_report = || WindowReport {
        blocks: 9_999,
        navigators: 0,
        chars: 0,
        depth_bound: 1,
        longest_bound: 0,
    };
    let cases = [
        (
            vec![Scripted::Refuse(
                IsolatedApplyError::CpuCeiling,
                observed_worker(
                    Some(52_000),
                    Some(WindowDecision::Fallback(FallbackReason::FactsAbsent)),
                ),
            )],
            RejectedCode::LimitExceeded,
            "limit_kind",
            "decode_apply_cpu_ms",
        ),
        (
            vec![Scripted::Refuse(
                IsolatedApplyError::WallCeiling,
                observed_worker(Some(60_000), None),
            )],
            RejectedCode::LimitExceeded,
            "limit_kind",
            "decode_apply_wall_ms",
        ),
        (
            vec![Scripted::Refuse(
                IsolatedApplyError::HostFailure(HostFailure::new(HostFailureKind::Crash, "scripted")),
                collab_core::isolation::WorkerObservation::default(),
            )],
            RejectedCode::ServerRejected,
            "reason",
            "isolated_apply_failed",
        ),
        (
            vec![
                Scripted::InProcessReporting(bad_report()),
                Scripted::InProcessReporting(bad_report()),
            ],
            RejectedCode::ServerRejected,
            "reason",
            "window_divergence",
        ),
    ];
    // Fewer than the streak of `server_rejected` answers that closes the connection: the
    // permanent ones are separated by the limit answers, and the streak is checked below.
    for (script, expected_code, key, expected) in cases {
        scripted_attempts::enable(document_id, script);
        let update = next_update_frame(&state, document_id).await;
        let sent_update_id = update_id_of(&update);
        send_frame(&mut ws, &update).await;
        let Rejection {
            update_id,
            code,
            recoverable,
            write_state,
            details,
        } = expect_rejection(recv_frame_or_close(&mut ws).await);
        assert_eq!(code, expected_code, "{expected}");
        assert_eq!(update_id, Some(sent_update_id), "{expected}");
        assert!(!recoverable, "{expected} is not retryable");
        assert_eq!(write_state, crate::flow::collab::frame::WriteState::NotApplied);
        assert_eq!(details.expect("details")[key], expected);
    }
    assert_eq!(read_head_seq(&state, document_id).await, head_seq_before);
    scratch.drop_self().await;
}

/// A-1, the end state of the review, over a real socket: a page whose setup used its CPU
/// budget does not answer `server_rejected{isolated_setup_exhausted}` write after write
/// until the session closes. The first write is decided by the full window, which refuses
/// it with the content limit; so are the writes that follow (the document is on the full
/// window). Four refusals, one more than the streak that closes a connection, leave the
/// socket open, and a write the full window accepts is accepted on it.
#[tokio::test]
async fn a_setup_that_used_its_cpu_budget_answers_the_content_limit_and_the_session_stays_open() {
    let _incremental = crate::config::test_support::enable_incremental_window();
    use crate::flow::collab::write::scripted_attempts::{self, Scripted};
    use collab_core::isolation::wire::WindowDecision;
    use collab_core::isolation::{HostFailure, HostFailureKind, IsolatedApplyError};
    use collab_core::window_check::FallbackReason;

    let scratch = scratch_or_skip!("setup-backstop-open");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let token = jwt_for(owner_id);
    let addr = spawn_server(state.clone()).await;
    let client_id = "setup-backstop-open-client";
    let ticket = issue_ticket(addr, &token, object_id, document_id, client_id).await;
    let (mut ws, head_seq_before) = open_session(addr, &ticket, client_id, document_id).await;

    let setup_exhausted = || {
        Scripted::Refuse(
            IsolatedApplyError::HostFailure(HostFailure::new(HostFailureKind::SetupTimeout, "scripted")),
            collab_core::isolation::WorkerObservation {
                setup_cpu_us: Some(4_900_000),
                ..observed_worker(None, None)
            },
        )
    };
    let cpu_kill = || {
        Scripted::Refuse(
            IsolatedApplyError::CpuCeiling,
            observed_worker(
                Some(52_000),
                Some(WindowDecision::Fallback(FallbackReason::FactsAbsent)),
            ),
        )
    };
    scripted_attempts::enable(
        document_id,
        vec![
            setup_exhausted(),
            cpu_kill(),
            cpu_kill(),
            cpu_kill(),
            cpu_kill(),
            Scripted::InProcess,
        ],
    );
    for round in 0..4 {
        let update = next_update_frame(&state, document_id).await;
        let sent_update_id = update_id_of(&update);
        send_frame(&mut ws, &update).await;
        let Rejection {
            update_id,
            code,
            recoverable,
            write_state,
            details,
        } = expect_rejection(recv_frame_or_close(&mut ws).await);
        assert_eq!(code, RejectedCode::LimitExceeded, "write {round}");
        assert_eq!(update_id, Some(sent_update_id));
        assert!(!recoverable);
        assert_eq!(write_state, crate::flow::collab::frame::WriteState::NotApplied);
        assert_eq!(details.expect("details")["limit_kind"], "decode_apply_cpu_ms");
    }
    assert_eq!(
        scripted_attempts::modes(document_id),
        [
            collab_core::isolation::WindowMode::Incremental,
            collab_core::isolation::WindowMode::Full,
            collab_core::isolation::WindowMode::Full,
            collab_core::isolation::WindowMode::Full,
            collab_core::isolation::WindowMode::Full,
        ],
        "the first write tried the setup and then the full window, the next ones the full window only"
    );
    assert_eq!(read_head_seq(&state, document_id).await, head_seq_before);

    let update = next_update_frame(&state, document_id).await;
    send_frame(&mut ws, &update).await;
    let Received::Frame(frame) = recv_frame_or_close(&mut ws).await else {
        panic!("the session survives four content-limit answers");
    };
    let Frame::Accepted { head_seq, .. } = *frame else {
        panic!("a write the full window accepts is accepted, got {frame:?}");
    };
    assert_eq!(head_seq, head_seq_before + 1);
    scratch.drop_self().await;
}

// -------------------------------------------------------------------------------------
// Epoch re-sourcing, replay answers, update_id on refusals, causal completeness
// -------------------------------------------------------------------------------------

/// The next `accepted`/`rejected` addressed to `update_id`, skipping fan-out and every
/// frame about another update. `None` when nothing answers within the timeout or the
/// socket closes -- the "no answer" this package exists to remove.
async fn collab_answer(ws: &mut WsStream, update_id: Uuid) -> Option<Frame> {
    loop {
        let next = tokio::time::timeout(Duration::from_secs(3), ws.next()).await.ok()??;
        let TMessage::Text(text) = next.ok()? else {
            continue;
        };
        let frame: Frame = serde_json::from_str(text.as_str()).ok()?;
        match &frame {
            Frame::Accepted { update_id: id, .. }
            | Frame::Rejected {
                update_id: Some(id), ..
            } if *id == update_id => {
                return Some(frame);
            }
            _ => {}
        }
    }
}

fn collab_update_id(frame: &Frame) -> Uuid {
    let Frame::Update { update_id, .. } = frame else {
        panic!("expected an update frame, got {frame:?}");
    };
    *update_id
}

async fn collab_set_grant(
    state: &AppState,
    workspace_id: Uuid,
    owner_id: Uuid,
    object_id: Uuid,
    member_id: Uuid,
    level: &str,
) {
    crate::flow::grants::set_grants(
        state,
        workspace_id,
        crate::flow::grants::SetGrantsInput {
            object_id,
            caller: crate::flow::grants::Caller {
                actor_id: owner_id,
                principal_kind: "user".to_string(),
                role: "owner".to_string(),
                origin: crate::flow::event_origin::CommandOrigin::first_request_from(
                    crate::flow::event_origin::EventSurface::Rest,
                ),
            },
            grants: vec![crate::flow::grants::GrantRequest {
                principal_kind: "user".to_string(),
                principal_id: member_id,
                level: level.to_string(),
            }],
            confirm_self_lockout: false,
            dry_run: false,
            idempotency_key: Uuid::new_v4().to_string(),
        },
    )
    .await
    .expect("the grant change commits");
}

/// `domain-model-v1.md` `authz_epoch`, 2026-10-10: a connection's open-time
/// epoch is a cache. After the owner changes B's grant (the workspace epoch advances), the
/// owner's next write on its existing connection is re-evaluated in place and accepted
/// (twice, so the refreshed epoch sticks), while B -- now `view` -- is `policy_rejected`.
#[tokio::test]
async fn epoch_change_is_resourced_in_place_for_existing_connections() {
    let scratch = scratch_or_skip!("surface-epoch-resource");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let member_id = collab_member(&state, workspace_id).await;
    exec(
        &state,
        "UPDATE flow_workspace_settings SET default_member_level = 'view' WHERE workspace_id = $1",
        vec![workspace_id.into()],
    )
    .await;
    collab_set_grant(&state, workspace_id, owner_id, object_id, member_id, "edit").await;

    let addr = spawn_server(state.clone()).await;
    let owner_ticket = issue_ticket(addr, &jwt_for(owner_id), object_id, document_id, "b6-owner").await;
    let (mut owner, _, _, _) = open_session_full(addr, &owner_ticket, "b6-owner", document_id).await;
    let member_ticket = issue_ticket(addr, &jwt_for(member_id), object_id, document_id, "b6-member").await;
    let (mut member, _, _, _) = open_session_full(addr, &member_ticket, "b6-member", document_id).await;

    let first = next_update_frame(&state, document_id).await;
    send_frame(&mut member, &first).await;
    let answer = collab_answer(&mut member, collab_update_id(&first)).await;
    assert!(
        matches!(answer, Some(Frame::Accepted { .. })),
        "B can write while edit: {answer:?}"
    );

    let epoch_before = crate::flow::collab::authz::read_epoch(&state.db, workspace_id)
        .await
        .expect("epoch reads");
    collab_set_grant(&state, workspace_id, owner_id, object_id, member_id, "view").await;
    let epoch_after = crate::flow::collab::authz::read_epoch(&state.db, workspace_id)
        .await
        .expect("epoch reads");
    assert!(epoch_after > epoch_before, "the grant change must advance the epoch");

    for round in 0..2 {
        let owner_update = next_update_frame(&state, document_id).await;
        send_frame(&mut owner, &owner_update).await;
        let answer = collab_answer(&mut owner, collab_update_id(&owner_update)).await;
        assert!(
            matches!(answer, Some(Frame::Accepted { .. })),
            "round {round}: the owner's permission did not change, its write must be accepted: {answer:?}"
        );
    }

    let updates_before = count_collab_updates(&state, document_id).await;
    let member_update = next_update_frame(&state, document_id).await;
    let member_update_id = collab_update_id(&member_update);
    send_frame(&mut member, &member_update).await;
    let answer = collab_answer(&mut member, member_update_id).await;
    assert!(
        matches!(
            answer,
            Some(Frame::Rejected {
                code: RejectedCode::PolicyRejected,
                write_state: WriteState::NotApplied,
                ..
            })
        ),
        "B was downgraded to view: its write must be policy_rejected: {answer:?}"
    );
    assert_eq!(count_collab_updates(&state, document_id).await, updates_before);
    scratch.drop_self().await;
}

/// `domain-model-v1.md` (`authz_epoch`): a connection admitted read-only caches its level
/// too. Once the actor is granted `edit` (the epoch advances), its next write on the
/// *same* connection is re-sourced and accepted instead of answered from the stale cache.
#[tokio::test]
async fn a_read_only_connection_granted_edit_is_resourced_and_accepted() {
    let scratch = scratch_or_skip!("read-only-upgrade-resource");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let member_id = collab_member(&state, workspace_id).await;
    exec(
        &state,
        "UPDATE flow_workspace_settings SET default_member_level = 'view' WHERE workspace_id = $1",
        vec![workspace_id.into()],
    )
    .await;
    let addr = spawn_server(state.clone()).await;
    let ticket = issue_ticket(addr, &jwt_for(member_id), object_id, document_id, "upgrade-member").await;
    let (mut member, _, _, _) = open_session_full(addr, &ticket, "upgrade-member", document_id).await;

    let refused = next_update_frame(&state, document_id).await;
    send_frame(&mut member, &refused).await;
    let answer = collab_answer(&mut member, collab_update_id(&refused)).await;
    assert!(
        matches!(
            answer,
            Some(Frame::Rejected {
                code: RejectedCode::PolicyRejected,
                ..
            })
        ),
        "a view-level connection cannot write: {answer:?}"
    );

    collab_set_grant(&state, workspace_id, owner_id, object_id, member_id, "edit").await;
    let updates_before = count_collab_updates(&state, document_id).await;
    let upgraded = next_update_frame(&state, document_id).await;
    send_frame(&mut member, &upgraded).await;
    let answer = collab_answer(&mut member, collab_update_id(&upgraded)).await;
    assert!(
        matches!(answer, Some(Frame::Accepted { .. })),
        "the connection is re-sourced after the grant and its write accepted: {answer:?}"
    );
    assert_eq!(count_collab_updates(&state, document_id).await, updates_before + 1);
    scratch.drop_self().await;
}

/// The other side of re-sourcing: an existing connection whose actor has since been removed
/// from the workspace, or left below `view` by a new boundary, is re-sourced to "may not
/// write" and its write is `policy_rejected` with nothing committed -- even though the
/// refreshed `checked_epoch` would now pass the commit-time fence. The authorization change
/// is made in SQL with no revocation notice, i.e. the window in which the epoch fence and
/// re-sourcing are the only barrier.
#[tokio::test]
async fn connections_whose_actor_lost_access_are_refused_after_resourcing() {
    let scratch = scratch_or_skip!("lost-access-resource");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let removed = collab_member(&state, workspace_id).await;
    let fenced = collab_member(&state, workspace_id).await;
    exec(
        &state,
        "UPDATE flow_workspace_settings SET default_member_level = 'view' WHERE workspace_id = $1",
        vec![workspace_id.into()],
    )
    .await;
    // One whole-table grant replacement naming both members.
    crate::flow::grants::set_grants(
        &state,
        workspace_id,
        crate::flow::grants::SetGrantsInput {
            object_id,
            caller: crate::flow::grants::Caller {
                actor_id: owner_id,
                principal_kind: "user".to_string(),
                role: "owner".to_string(),
                origin: crate::flow::event_origin::CommandOrigin::first_request_from(
                    crate::flow::event_origin::EventSurface::Rest,
                ),
            },
            grants: [removed, fenced]
                .into_iter()
                .map(|principal_id| crate::flow::grants::GrantRequest {
                    principal_kind: "user".to_string(),
                    principal_id,
                    level: "edit".to_string(),
                })
                .collect(),
            confirm_self_lockout: false,
            dry_run: false,
            idempotency_key: Uuid::new_v4().to_string(),
        },
    )
    .await
    .expect("the grant change commits");
    let addr = spawn_server(state.clone()).await;
    let mut sockets = Vec::new();
    for (member, label) in [(removed, "lost-removed"), (fenced, "lost-fenced")] {
        let ticket = issue_ticket(addr, &jwt_for(member), object_id, document_id, label).await;
        let (mut ws, _, _, _) = open_session_full(addr, &ticket, label, document_id).await;
        let update = next_update_frame(&state, document_id).await;
        send_frame(&mut ws, &update).await;
        let answer = collab_answer(&mut ws, collab_update_id(&update)).await;
        assert!(
            matches!(answer, Some(Frame::Accepted { .. })),
            "{label} writes while edit: {answer:?}"
        );
        sockets.push((ws, label));
    }

    let bump = "UPDATE flow_workspace_settings SET authz_epoch = authz_epoch + 1 WHERE workspace_id = $1";
    // `removed` leaves the workspace.
    exec(&state, bump, vec![workspace_id.into()]).await;
    exec(
        &state,
        "DELETE FROM workspace_members WHERE workspace_id = $1 AND user_id = $2",
        vec![workspace_id.into(), removed.into()],
    )
    .await;
    // `fenced` stays a member, but the page becomes a boundary with no grant for it.
    exec(&state, bump, vec![workspace_id.into()]).await;
    exec(
        &state,
        "UPDATE flow_objects SET inherit_from_parent = false WHERE id = $1",
        vec![object_id.into()],
    )
    .await;
    exec(
        &state,
        "DELETE FROM flow_object_grants WHERE object_id = $1 AND principal_id = $2",
        vec![object_id.into(), fenced.into()],
    )
    .await;

    for (ws, label) in &mut sockets {
        let updates_before = count_collab_updates(&state, document_id).await;
        let update = next_update_frame(&state, document_id).await;
        send_frame(ws, &update).await;
        let answer = collab_answer(ws, collab_update_id(&update)).await;
        assert!(
            matches!(
                answer,
                Some(Frame::Rejected {
                    code: RejectedCode::PolicyRejected,
                    write_state: WriteState::NotApplied,
                    ..
                })
            ),
            "{label}: a connection whose actor lost access must be policy_rejected: {answer:?}"
        );
        assert_eq!(
            count_collab_updates(&state, document_id).await,
            updates_before,
            "{label}: nothing is committed"
        );
    }
    scratch.drop_self().await;
}

/// `collab-protocol-v1.md` 2026-10-10: re-sending an already-committed
/// `update_id` is answered with the original receipt (same seq, frontier and event id),
/// on a fresh connection and on the connection that committed it.
#[tokio::test]
async fn same_update_id_replay_is_answered_with_the_original_receipt() {
    let scratch = scratch_or_skip!("surface-replay-answer");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let addr = spawn_server(state.clone()).await;
    let ticket = issue_ticket(addr, &jwt_for(owner_id), object_id, document_id, "b6-replay").await;
    let (mut first_ws, _, _, _) = open_session_full(addr, &ticket, "b6-replay", document_id).await;
    let update = next_update_frame(&state, document_id).await;
    let update_id = collab_update_id(&update);
    send_frame(&mut first_ws, &update).await;
    let Some(Frame::Accepted {
        head_seq,
        head_frontier,
        event_id,
        ..
    }) = collab_answer(&mut first_ws, update_id).await
    else {
        panic!("the first send is accepted");
    };
    let updates_after_commit = count_collab_updates(&state, document_id).await;

    send_frame(&mut first_ws, &update).await;
    let same_connection = collab_answer(&mut first_ws, update_id).await;
    assert!(
        matches!(&same_connection, Some(Frame::Accepted { head_seq: s, head_frontier: f, event_id: e, .. })
            if *s == head_seq && *f == head_frontier && *e == event_id),
        "a replay on the committing connection is answered with the original receipt: {same_connection:?}"
    );

    let ticket = issue_ticket(addr, &jwt_for(owner_id), object_id, document_id, "b6-replay").await;
    let (mut second_ws, snapshot_head, _, _) = open_session_full(addr, &ticket, "b6-replay", document_id).await;
    assert!(
        snapshot_head >= head_seq,
        "the reconnect snapshot already contains the update"
    );
    send_frame(&mut second_ws, &update).await;
    let reconnected = collab_answer(&mut second_ws, update_id).await;
    assert!(
        matches!(&reconnected, Some(Frame::Accepted { head_seq: s, head_frontier: f, event_id: e, .. })
            if *s == head_seq && *f == head_frontier && *e == event_id),
        "a replay after reconnecting is answered with the original receipt: {reconnected:?}"
    );
    assert_eq!(
        count_collab_updates(&state, document_id).await,
        updates_after_commit,
        "a replay writes nothing"
    );
    scratch.drop_self().await;
}

/// A `rejected` answering an `update` names its `update_id`, including the
/// `update_rate` and the pre-decode `frame_rate` limiter refusals.
#[tokio::test]
async fn rate_limit_rejections_carry_the_update_id() {
    let scratch = scratch_or_skip!("surface-rate-update-id");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    let addr = spawn_server(state.clone()).await;

    // update_rate: flood updates (wrong document id, so an admitted one is an ordinary
    // invalid_update) until one is refused by the limiter.
    let ticket = issue_ticket(addr, &jwt_for(owner_id), object_id, document_id, "b6-update-rate").await;
    let (mut ws, _) = open_session(addr, &ticket, "b6-update-rate", document_id).await;
    let mut limited = None;
    for n in 0..55u64 {
        let update_id = Uuid::new_v4();
        send_frame(
            &mut ws,
            &Frame::Update {
                protocol_version: PROTOCOL_VERSION,
                document_id: Uuid::new_v4(),
                update_id,
                base_frontier: String::new(),
                bytes: String::new(),
                idempotency_key: None,
                origin: format!("b6-update-flood-{n}"),
                message: None,
            },
        )
        .await;
        let reply = recv_frame(&mut ws).await;
        if let Frame::Rejected {
            code: RejectedCode::LimitExceeded,
            update_id: answered,
            ..
        } = reply
        {
            limited = Some((update_id, answered));
            break;
        }
    }
    let (sent, answered) = limited.expect("the update flood reaches the update_rate limiter");
    assert_eq!(answered, Some(sent), "the update_rate refusal names the refused update");
    drop(ws);

    // frame_rate: exhaust the frame budget with pings sent back to back, then send
    // updates; whatever answers them must carry their update_id.
    let ticket = issue_ticket(addr, &jwt_for(owner_id), object_id, document_id, "b6-frame-rate").await;
    let (mut ws, _) = open_session(addr, &ticket, "b6-frame-rate", document_id).await;
    let mut texts = Vec::new();
    for n in 0..90 {
        texts.push(
            serde_json::to_string(&Frame::Ping {
                protocol_version: PROTOCOL_VERSION,
                nonce: format!("b6-{n}"),
            })
            .expect("ping serializes"),
        );
    }
    let update_ids = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
    for update_id in update_ids {
        texts.push(
            serde_json::to_string(&Frame::Update {
                protocol_version: PROTOCOL_VERSION,
                document_id: Uuid::new_v4(),
                update_id,
                base_frontier: String::new(),
                bytes: String::new(),
                idempotency_key: None,
                origin: "b6-frame-flood".to_string(),
                message: None,
            })
            .expect("update serializes"),
        );
    }
    for text in texts {
        send_raw_text(&mut ws, text).await;
    }
    let mut answers = Vec::new();
    let mut frame_rate_refusals_of_updates = 0;
    for _ in 0..93 {
        let reply = recv_frame(&mut ws).await;
        if let Frame::Rejected {
            update_id: Some(id),
            details,
            ..
        } = &reply
            && update_ids.contains(id)
        {
            answers.push(*id);
            frame_rate_refusals_of_updates +=
                usize::from(details.as_ref().is_some_and(|d| d["limit_kind"] == "frame_rate"));
        }
    }
    assert_eq!(
        answers.len(),
        3,
        "every flooded update is answered by its update_id: {answers:?}"
    );
    assert!(
        frame_rate_refusals_of_updates >= 1,
        "at least one update must have been refused by frame_rate itself"
    );
    scratch.drop_self().await;
}

/// `collab-protocol-v1.md` / `error-mapping-v1.md`: an update whose causal
/// dependencies are not in the document is `invalid_update` with
/// `details.reason="causal_dependency_missing"`, gets no seq and writes nothing.
#[tokio::test]
async fn causally_incomplete_update_is_refused_without_a_seq() {
    use collab_core::{CollabEngine, LoroCollabEngine};
    let scratch = scratch_or_skip!("surface-causal");
    let state = state_for(scratch.db.clone());
    let (workspace_id, owner_id) = seed_workspace(&state).await;
    let (object_id, document_id) = create_page(&state, workspace_id, owner_id).await;
    #[derive(sea_orm::FromQueryResult)]
    struct SnapshotRow {
        snapshot: Vec<u8>,
    }
    let row = SnapshotRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT snapshot FROM collab_documents WHERE id = $1",
        vec![document_id.into()],
    ))
    .one(&state.db)
    .await
    .expect("snapshot query runs")
    .expect("document row exists");
    let mut engine = LoroCollabEngine::load(&row.snapshot).expect("snapshot loads");
    engine.set_title("first, never sent").expect("first edit");
    let after_first = engine.frontier();
    engine.set_title("second, depends on the first").expect("second edit");
    let dependent = engine.export_from(&after_first).expect("dependent update exports");

    let addr = spawn_server(state.clone()).await;
    let ticket = issue_ticket(addr, &jwt_for(owner_id), object_id, document_id, "b6-causal").await;
    let (mut ws, head_before) = open_session(addr, &ticket, "b6-causal", document_id).await;
    let updates_before = count_collab_updates(&state, document_id).await;
    let update_id = Uuid::new_v4();
    send_frame(
        &mut ws,
        &Frame::Update {
            protocol_version: PROTOCOL_VERSION,
            document_id,
            update_id,
            base_frontier: crate::flow::projection::encode_frontier(&after_first),
            bytes: encode_b64(&dependent),
            idempotency_key: None,
            origin: "b6-causal".to_string(),
            message: None,
        },
    )
    .await;
    let answer = collab_answer(&mut ws, update_id).await;
    let Some(Frame::Rejected {
        code: RejectedCode::InvalidUpdate,
        write_state: WriteState::NotApplied,
        details,
        ..
    }) = &answer
    else {
        panic!("a causally incomplete update must be refused as invalid_update: {answer:?}");
    };
    assert_eq!(
        details.as_ref().and_then(|d| d["reason"].as_str()),
        Some("causal_dependency_missing"),
        "{answer:?}"
    );
    assert_eq!(
        read_head_seq(&state, document_id).await,
        head_before,
        "no seq is assigned"
    );
    assert_eq!(
        count_collab_updates(&state, document_id).await,
        updates_before,
        "nothing is stored"
    );
    scratch.drop_self().await;
}
