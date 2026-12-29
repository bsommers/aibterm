//! Mailbox v2: ordering, leases, dead letters, persistence, exactly-once.

mod qa_common;

use aibterm_client::Client;
use aibterm_core::*;
use qa_common::*;
use std::collections::HashSet;
use std::time::{Duration, Instant};

async fn nack(c: &mut Client, e: &MailEnvelope, requeue: bool) -> CommandResult {
    call(
        c,
        Command::MailboxNack {
            id: e.id.clone(),
            lease_token: e.lease_token.clone(),
            requeue,
        },
    )
    .await
}

async fn dead(c: &mut Client, agent: Option<&str>) -> Vec<MailEnvelope> {
    match call(
        c,
        Command::MailboxDeadLetters {
            agent: agent.map(to),
            limit: None,
            after: None,
        },
    )
    .await
    {
        CommandResult::MailList { messages, .. } => messages,
        other => panic!("{other:?}"),
    }
}

fn subjects(v: &[MailEnvelope]) -> Vec<&str> {
    v.iter().map(|e| e.subject.as_str()).collect()
}

#[tokio::test]
async fn fifo_per_recipient() {
    let d = Daemon::start();
    let mut c = d.client().await;
    for i in 0..20 {
        send(&mut c, "a", &i.to_string()).await;
        send(&mut c, "b", &format!("b{i}")).await;
    }
    for i in 0..20 {
        assert_eq!(
            recv(&mut c, "a", None).await.unwrap().subject,
            i.to_string()
        );
    }
    assert!(recv(&mut c, "a", None).await.is_none());
    assert_eq!(recv(&mut c, "b", None).await.unwrap().subject, "b0");
}

#[tokio::test]
async fn lease_ack_double_ack_and_wrong_token() {
    let d = Daemon::start();
    let mut c = d.client().await;
    send(&mut c, "a", "one").await;
    let e = recv(&mut c, "a", Some(60_000)).await.unwrap();
    assert_eq!(e.delivery_count, 1);
    assert!(recv(&mut c, "a", Some(60_000)).await.is_none());
    let mut forged = e.clone();
    forged.lease_token = Some("forged".into());
    assert!(is_error(&ack(&mut c, &forged).await));
    assert!(is_error(&nack(&mut c, &forged, false).await));
    assert_eq!(ack(&mut c, &e).await, CommandResult::Empty);
    assert!(is_error(&ack(&mut c, &e).await));
    assert!(is_error(&nack(&mut c, &e, true).await));
    assert!(dead(&mut c, None).await.is_empty());
}

#[tokio::test]
async fn stale_token_is_refused_after_redelivery() {
    let d = Daemon::start();
    let mut c = d.client().await;
    send(&mut c, "a", "one").await;
    let first = recv(&mut c, "a", Some(30)).await.unwrap();
    // A blocking recv wakes when the first lease lapses.
    let second = recv_wait(&mut c, "a", 5_000, Some(60_000)).await.unwrap();
    assert_eq!(second.id, first.id);
    assert_eq!(second.delivery_count, 2);
    assert!(is_error(&ack(&mut c, &first).await));
    assert_eq!(ack(&mut c, &second).await, CommandResult::Empty);
}

#[tokio::test]
async fn nack_redelivers_at_the_front_then_dead_letters() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let mut m = msg("poison", "");
    m.max_deliveries = Some(2);
    send_msg(&mut c, "a", m).await;
    send(&mut c, "a", "next").await;
    for attempt in 1..=2 {
        let e = recv(&mut c, "a", Some(60_000)).await.unwrap();
        assert_eq!((e.subject.as_str(), e.delivery_count), ("poison", attempt));
        nack(&mut c, &e, true).await;
    }
    assert_eq!(recv(&mut c, "a", None).await.unwrap().subject, "next");
    let dl = dead(&mut c, Some("a")).await;
    assert_eq!(subjects(&dl), ["poison"]);
    assert_eq!(
        dl[0].dead_letter_reason.as_deref(),
        Some("max_deliveries_exceeded")
    );
    assert!(dead(&mut c, Some("other")).await.is_empty());
}

#[tokio::test]
async fn expired_leases_count_towards_max_deliveries_and_nack_no_requeue() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let mut m = msg("lapses", "");
    m.max_deliveries = Some(1);
    send_msg(&mut c, "a", m).await;
    send(&mut c, "a", "refused").await;
    assert_eq!(recv(&mut c, "a", Some(1)).await.unwrap().subject, "lapses");
    tokio::time::sleep(Duration::from_millis(20)).await;
    let e = recv(&mut c, "a", Some(60_000)).await.unwrap();
    assert_eq!(e.subject, "refused");
    nack(&mut c, &e, false).await;
    let dl = dead(&mut c, None).await;
    let mut got = subjects(&dl);
    got.sort_unstable();
    assert_eq!(got, ["lapses", "refused"]);
}

#[tokio::test]
async fn ttl_expiry_dead_letters_instead_of_delivering() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let mut m = msg("now", "");
    m.ttl_secs = Some(0);
    send_msg(&mut c, "a", m).await;
    assert!(recv(&mut c, "a", None).await.is_none());
    let mut m = msg("soon", "");
    m.ttl_secs = Some(1);
    send_msg(&mut c, "a", m).await;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let dl = dead(&mut c, Some("a")).await;
    assert_eq!(subjects(&dl), ["now", "soon"]);
    assert!(recv(&mut c, "a", None).await.is_none());
    let mut m = msg("forever", "");
    m.ttl_secs = Some(u64::MAX);
    let r = call(
        &mut c,
        Command::MailboxSend {
            to: to("a"),
            msg: m,
        },
    )
    .await;
    assert!(is_error(&r), "{r:?}");
    let r = call(
        &mut c,
        Command::MailboxRecv {
            agent: to("a"),
            wait_ms: None,
            lease_ms: Some(u64::MAX),
        },
    )
    .await;
    assert!(is_error(&r), "{r:?}");
}

#[tokio::test]
async fn hostile_addresses_and_large_bodies_roundtrip() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let body = "z\n\"\\字\u{0}".repeat(60_000);
    for name in ["../../escape", "a b", "session:nope", "字🦀"] {
        send_msg(&mut c, name, msg("s", &body)).await;
    }
    d.assert_healthy().await;
    assert!(!d.path().join("escape").exists());
    for name in ["../../escape", "a b", "session:nope", "字🦀"] {
        assert_eq!(recv(&mut c, name, None).await.unwrap().body, body);
    }
}

async fn survives_restart(graceful: bool) {
    let mut d = Daemon::start();
    let mut c = d.client().await;
    send(&mut c, "a", "acked").await;
    send(&mut c, "a", "consumed-legacy").await;
    let e = recv(&mut c, "a", Some(60_000)).await.unwrap();
    ack(&mut c, &e).await;
    recv(&mut c, "a", None).await.unwrap();
    send(&mut c, "a", "leased").await;
    let leased = recv(&mut c, "a", Some(60_000)).await.unwrap();
    send(&mut c, "a", "bad").await;
    let bad = recv(&mut c, "a", Some(60_000)).await.unwrap();
    nack(&mut c, &bad, false).await;
    for i in 0..5 {
        send(&mut c, "a", &format!("p{i}")).await;
    }
    if graceful {
        assert!(d.sigterm(LIMIT));
    }
    d.restart(&[]);
    let mut c = d.client().await;
    assert_eq!(subjects(&dead(&mut c, None).await), ["bad"]);
    for i in 0..5 {
        assert_eq!(
            recv(&mut c, "a", None).await.unwrap().subject,
            format!("p{i}")
        );
    }
    assert!(recv(&mut c, "a", None).await.is_none());
    assert_eq!(ack(&mut c, &leased).await, CommandResult::Empty);
}

#[tokio::test]
async fn state_survives_sigterm_restart() {
    survives_restart(true).await;
}

#[tokio::test]
async fn state_survives_sigkill_restart() {
    survives_restart(false).await;
}

#[tokio::test]
async fn corrupt_mail_files_do_not_block_startup_or_delivery() {
    let mut d = Daemon::start();
    let mut c = d.client().await;
    send(&mut c, "a", "good").await;
    for name in ["mail/junk.json", "mail/dead-letter/junk.json"] {
        std::fs::write(d.path().join(name), "{trunc").unwrap();
    }
    d.restart(&[]);
    let mut c = d.client().await;
    assert_eq!(recv(&mut c, "a", None).await.unwrap().subject, "good");
    assert!(dead(&mut c, None).await.is_empty());
}

fn set_mode(path: &std::path::Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[tokio::test]
async fn ack_that_cannot_delete_reports_an_error_or_stays_acked() {
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let mut d = Daemon::start();
    let mut c = d.client().await;
    send(&mut c, "a", "once").await;
    let e = recv(&mut c, "a", Some(500)).await.unwrap();
    let mail = d.path().join("mail");
    set_mode(&mail, 0o500);
    let r = ack(&mut c, &e).await;
    set_mode(&mail, 0o700);
    if is_error(&r) {
        return;
    }
    d.restart(&[]);
    let mut c = d.client().await;
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        let again = recv(&mut c, "a", None).await;
        assert!(again.is_none(), "acked message redelivered: {again:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn exactly_once(lease: Option<u64>) {
    const RECEIVERS: usize = 20;
    const MESSAGES: usize = 300;
    let d = Daemon::start();
    let mut tasks = Vec::new();
    for _ in 0..RECEIVERS {
        let mut c = d.client().await;
        tasks.push(tokio::spawn(async move {
            let mut got = Vec::new();
            while let Some(e) = recv_wait(&mut c, "q", 1_500, lease).await {
                if lease.is_some() {
                    assert_eq!(ack(&mut c, &e).await, CommandResult::Empty);
                }
                got.push(e.subject);
            }
            got
        }));
    }
    let mut c = d.client().await;
    for i in 0..MESSAGES {
        send(&mut c, "q", &i.to_string()).await;
    }
    let mut all = Vec::new();
    for t in tasks {
        all.extend(t.await.unwrap());
    }
    assert_eq!(all.len(), MESSAGES);
    assert_eq!(all.iter().collect::<HashSet<_>>().len(), MESSAGES);
    assert_eq!(std::fs::read_dir(d.path().join("mail")).unwrap().count(), 1);
}

#[tokio::test]
async fn concurrent_receivers_get_each_message_once() {
    exactly_once(None).await;
}

#[tokio::test]
async fn concurrent_leasing_receivers_get_each_message_once() {
    exactly_once(Some(60_000)).await;
}

#[tokio::test]
async fn empty_recipient_is_rejected() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let r = call(
        &mut c,
        Command::MailboxSend {
            to: to(""),
            msg: msg("s", "b"),
        },
    )
    .await;
    assert!(is_error(&r), "{r:?}");
}

async fn health(c: &mut Client) -> DaemonHealth {
    match call(c, Command::DaemonHealth).await {
        CommandResult::DaemonHealth(h) => h,
        other => panic!("{other:?}"),
    }
}

async fn wait_connections(c: &mut Client, want: usize) {
    let deadline = Instant::now() + LIMIT;
    while health(c).await.connections_active != want {
        assert!(Instant::now() < deadline, "never {want} connections");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

const PARKED_RECV: &[u8] =
    b"{\"v\":1,\"id\":1,\"cmd\":{\"cmd\":\"mailbox_recv\",\"agent\":\"a\",\"wait_ms\":20000}}\n";

#[tokio::test]
async fn disconnected_waiter_does_not_swallow_mail() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let mut gone = d.raw().await;
    gone.send(PARKED_RECV).await;
    // The daemon must have the waiter's connection before it is abandoned.
    wait_connections(&mut c, 2).await;
    drop(gone);
    // Wait for the daemon to finish with the abandoned connection. Give up
    // quietly so that a swallowed message fails the assertion below.
    let deadline = Instant::now() + Duration::from_secs(5);
    while health(&mut c).await.connections_active > 1 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(health(&mut c).await.connections_active, 1);
    send(&mut c, "a", "precious").await;
    let got = recv(&mut c, "a", None).await;
    assert_eq!(got.map(|e| e.subject).as_deref(), Some("precious"));
}

/// A second request already on the wire hides the disconnect from the waiter,
/// so the message is taken and the reply write fails.
#[tokio::test]
async fn mail_whose_reply_cannot_be_written_stays_deliverable() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let mut gone = d.raw().await;
    gone.send(PARKED_RECV).await;
    gone.send(PARKED_RECV).await;
    // The daemon must have the waiter's connection before it is abandoned,
    // or the message below could be received before the waiter exists.
    wait_connections(&mut c, 2).await;
    drop(gone);
    let sent = send(&mut c, "a", "precious").await;
    // The abandoned connection ends once its write has failed.
    wait_connections(&mut c, 1).await;
    let got = recv(&mut c, "a", None).await;
    assert_eq!(got.map(|e| e.id), Some(sent.id));
}

/// The reply is written before the delete, so the delete failure is reported by
/// the next receive.
#[tokio::test]
async fn receive_that_cannot_delete_is_reported_by_the_next_receive() {
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let d = Daemon::start();
    let mut c = d.client().await;
    send(&mut c, "a", "first").await;
    send(&mut c, "a", "second").await;
    let mail = d.path().join("mail");
    set_mode(&mail, 0o500);
    assert_eq!(recv(&mut c, "a", None).await.unwrap().subject, "first");
    let r = call(
        &mut c,
        Command::MailboxRecv {
            agent: to("a"),
            wait_ms: None,
            lease_ms: None,
        },
    )
    .await;
    set_mode(&mail, 0o700);
    assert!(is_error(&r), "{r:?}");
    assert_eq!(recv(&mut c, "a", None).await.unwrap().subject, "second");
    assert!(recv(&mut c, "a", None).await.is_none());
}

/// A message file that cannot be deleted holds up its own recipient only.
#[tokio::test]
async fn an_undeletable_message_holds_up_only_its_recipient() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let stuck = send(&mut c, "a", "stuck").await;
    send(&mut c, "a", "later").await;
    // A directory that is not empty cannot be removed as a file.
    let file = d.path().join("mail").join(format!("{}.json", stuck.id));
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    std::fs::write(file.join("keep"), "").unwrap();
    assert_eq!(recv(&mut c, "a", None).await.unwrap().subject, "stuck");

    send(&mut c, "b", "other").await;
    assert_eq!(recv(&mut c, "b", None).await.unwrap().subject, "other");
    let r = call(
        &mut c,
        Command::MailboxRecv {
            agent: to("a"),
            wait_ms: None,
            lease_ms: None,
        },
    )
    .await;
    assert!(is_error(&r), "{r:?}");

    std::fs::remove_dir_all(&file).unwrap();
    assert_eq!(recv(&mut c, "a", None).await.unwrap().subject, "later");
}

/// Every round races a nack-with-requeue against a receive of the same message,
/// then a restart checks that disk followed the same order as memory.
#[tokio::test]
async fn racing_nack_and_receive_leave_disk_matching_memory() {
    const ROUNDS: usize = 600;
    let mut d = Daemon::start();
    let mut c = d.client().await;
    let mut racer = d.client().await;
    let mut consumed = HashSet::new();
    let mut held = Vec::new();
    for i in 0..ROUNDS {
        let mut m = msg(&i.to_string(), "body");
        m.max_deliveries = Some(10);
        send_msg(&mut c, "a", m).await;
        let first = recv(&mut c, "a", Some(600_000)).await.unwrap();
        let lease = (i % 3 != 0).then_some(600_000);
        let receive = async {
            let deadline = Instant::now() + LIMIT;
            loop {
                if let Some(e) = recv(&mut racer, "a", lease).await {
                    return e;
                }
                assert!(Instant::now() < deadline, "requeued message never arrived");
            }
        };
        let (_, got) = tokio::join!(nack(&mut c, &first, true), receive);
        assert_eq!(got.id, first.id);
        match i % 3 {
            0 => {
                consumed.insert(got.id);
            }
            1 => {
                assert_eq!(ack(&mut c, &got).await, CommandResult::Empty);
                consumed.insert(got.id);
            }
            _ => held.push(got),
        }
    }
    d.restart(&[]);
    let mut c = d.client().await;
    // Held messages are still leased, so anything delivered now was consumed
    // before the restart or lost its lease.
    if let Some(e) = recv(&mut c, "a", None).await {
        let acked = consumed.contains(&e.id);
        panic!("delivered after restart (consumed: {acked}): {e:?}");
    }
    assert!(dead(&mut c, None).await.is_empty());
    for e in &held {
        assert_eq!(ack(&mut c, e).await, CommandResult::Empty, "missing {e:?}");
    }
}

async fn page(
    c: &mut Client,
    limit: Option<u32>,
    after: Option<String>,
) -> (Vec<String>, Option<String>) {
    let cmd = Command::MailboxDeadLetters {
        agent: None,
        limit,
        after,
    };
    match call(c, cmd).await {
        CommandResult::MailList {
            messages,
            next_cursor,
        } => (messages.into_iter().map(|e| e.id).collect(), next_cursor),
        other => panic!("{other:?}"),
    }
}

/// 66 bodies of 512 KiB are more than one reply line may carry.
#[tokio::test]
async fn large_dead_letter_queue_is_still_listable() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let body = "b".repeat(MAIL_MAX_BODY_BYTES);
    let mut sent = Vec::new();
    for _ in 0..66 {
        let mut m = msg("big", &body);
        m.ttl_secs = Some(0);
        sent.push(send_msg(&mut c, "a", m).await.id);
    }
    let (mut got, mut next) = page(&mut c, None, None).await;
    assert!(
        next.is_some(),
        "one page cannot hold {} letters",
        sent.len()
    );
    while let Some(cursor) = next {
        let (more, after) = page(&mut c, Some(500), Some(cursor)).await;
        assert!(!more.is_empty());
        got.extend(more);
        next = after;
    }
    assert_eq!(got, sent);
}

#[tokio::test]
async fn sends_over_a_size_limit_are_refused_and_store_nothing() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let long = "x".repeat(MAIL_MAX_BODY_BYTES + 1);
    for (name, m, limit) in [
        ("a", msg("s", &long), "524288"),
        ("a", msg(&long[..MAIL_MAX_SUBJECT_BYTES + 1], "b"), "1024"),
        ("a\tb", msg("s", "b"), "control characters"),
    ] {
        let r = call(
            &mut c,
            Command::MailboxSend {
                to: to(name),
                msg: m,
            },
        )
        .await;
        assert!(
            matches!(&r, CommandResult::Error { message } if message.contains(limit)),
            "{r:?}"
        );
    }
    assert_eq!(std::fs::read_dir(d.path().join("mail")).unwrap().count(), 1);
}

#[tokio::test]
async fn a_leased_message_is_not_settled_without_its_token() {
    let d = Daemon::start();
    let mut c = d.client().await;
    send(&mut c, "a", "one").await;
    let e = recv(&mut c, "a", Some(60_000)).await.unwrap();
    let mut anonymous = e.clone();
    anonymous.lease_token = None;
    assert!(is_error(&ack(&mut c, &anonymous).await));
    assert!(is_error(&nack(&mut c, &anonymous, false).await));
    assert_eq!(ack(&mut c, &e).await, CommandResult::Empty);
}

#[tokio::test]
async fn dead_letters_are_paged_and_purged() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let mut sent = Vec::new();
    for name in ["a", "b", "b"] {
        let mut m = msg("s", "b");
        m.ttl_secs = Some(0);
        sent.push(send_msg(&mut c, name, m).await.id);
    }
    let (first, next) = page(&mut c, Some(2), None).await;
    assert_eq!(first, sent[..2]);
    let (rest, end) = page(&mut c, Some(2), next).await;
    assert_eq!((rest.as_slice(), end), (&sent[2..], None));
    for (agent, removed) in [(Some("b"), 2), (None, 1), (None, 0)] {
        let cmd = Command::MailboxDeadLetterPurge {
            agent: agent.map(to),
        };
        assert_eq!(
            call(&mut c, cmd).await,
            CommandResult::MailPurged { removed }
        );
    }
    assert!(dead(&mut c, None).await.is_empty());
}

/// A message as it lies on disk, `dead_secs` after it became a dead letter.
fn stored(to_name: &str, dead_secs: Option<i64>) -> MailEnvelope {
    let now = chrono::Utc::now();
    let at = |secs| (now - chrono::Duration::seconds(secs)).to_rfc3339();
    MailEnvelope {
        id: CheckpointId::new().0.to_string(),
        to: to(to_name),
        from: None,
        subject: "s".into(),
        body: "b".into(),
        created_at: at(dead_secs.unwrap_or(0)),
        lease_token: None,
        lease_expires_at: None,
        delivery_count: 0,
        max_deliveries: None,
        expires_at: None,
        dead_letter_reason: dead_secs.map(|_| "nacked".into()),
        replayed_from: None,
        replayed_to: None,
        dead_lettered_at: dead_secs.map(at),
    }
}

/// Start a daemon on a home that already holds `mail`.
fn seeded(mail: &[MailEnvelope]) -> Daemon {
    let home = tempfile::tempdir().unwrap();
    let dead_letters = home.path().join("mail/dead-letter");
    std::fs::create_dir_all(&dead_letters).unwrap();
    for env in mail {
        let dir = match env.dead_lettered_at {
            Some(_) => dead_letters.clone(),
            None => home.path().join("mail"),
        };
        let data = serde_json::to_vec(env).unwrap();
        std::fs::write(dir.join(format!("{}.json", env.id)), data).unwrap();
    }
    Daemon::start_in(home, &[])
}

/// A directory with a file in it cannot be deleted as a file.
fn make_undeletable(d: &Daemon, env: &MailEnvelope) -> std::path::PathBuf {
    let file = d.path().join(format!("mail/dead-letter/{}.json", env.id));
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    std::fs::write(file.join("keep"), "").unwrap();
    file
}

/// A full set of dead letters whose oldest file cannot be deleted, and one
/// expired message that the next request moves there.
async fn prune_will_fail(d: &Daemon, c: &mut Client, oldest: &MailEnvelope) {
    let mut m = msg("expired", "");
    m.ttl_secs = Some(0);
    send_msg(c, "a", m).await;
    make_undeletable(d, oldest);
}

async fn assert_prune_failure_is_only_counted(c: &mut Client, oldest: &MailEnvelope) {
    assert_eq!(health(c).await.mailbox.persistence_failures, 1);
    assert_eq!(health(c).await.mailbox.dead_letters, 1000);
    let (first, _) = page(c, Some(1), None).await;
    assert_ne!(first[0], oldest.id);
}

fn full_dead_letters() -> Vec<MailEnvelope> {
    (0..1000).map(|i| stored("old", Some(2000 - i))).collect()
}

#[tokio::test]
async fn failed_prune_delete_does_not_fail_a_send() {
    let mail = full_dead_letters();
    let d = seeded(&mail);
    let mut c = d.client().await;
    prune_will_fail(&d, &mut c, &mail[0]).await;
    send(&mut c, "b", "unrelated").await;
    assert_prune_failure_is_only_counted(&mut c, &mail[0]).await;
    assert_eq!(recv(&mut c, "b", None).await.unwrap().subject, "unrelated");
}

#[tokio::test]
async fn failed_prune_delete_does_not_fail_a_receive() {
    let mail = full_dead_letters();
    let d = seeded(&mail);
    let mut c = d.client().await;
    send(&mut c, "b", "unrelated").await;
    prune_will_fail(&d, &mut c, &mail[0]).await;
    let got = recv(&mut c, "b", Some(60_000)).await.unwrap();
    assert_eq!(got.subject, "unrelated");
    assert_prune_failure_is_only_counted(&mut c, &mail[0]).await;
}

#[tokio::test]
async fn purge_forgets_what_it_deleted_and_keeps_the_rest() {
    let mail: Vec<_> = (0..3).map(|i| stored("a", Some(30 - i))).collect();
    let d = seeded(&mail);
    let mut c = d.client().await;
    // The socket is bound before startup loads the mailbox. Wait for all
    // three letters to be in memory before replacing one file on disk.
    assert_eq!(health(&mut c).await.mailbox.dead_letters, 3);
    let file = make_undeletable(&d, &mail[1]);
    let purge = Command::MailboxDeadLetterPurge { agent: None };
    let r = call(&mut c, purge.clone()).await;
    assert!(
        matches!(&r, CommandResult::Error { message }
            if message.contains("removed 2") && message.contains("1 could not")),
        "{r:?}"
    );
    assert_eq!(page(&mut c, None, None).await.0, [mail[1].id.clone()]);
    let h = health(&mut c).await.mailbox;
    assert_eq!((h.dead_letters, h.persistence_failures), (1, 1));
    std::fs::remove_dir_all(file).unwrap();
    assert_eq!(
        call(&mut c, purge).await,
        CommandResult::MailPurged { removed: 1 }
    );
}

fn replay(id: &str, dry_run: bool) -> Command {
    Command::MailboxDeadLetterReplay {
        id: id.into(),
        dry_run,
    }
}

#[tokio::test]
async fn queue_limit_applies_to_send_and_replay_through_the_daemon() {
    let mut mail: Vec<_> = (0..1000).map(|_| stored("a", None)).collect();
    let letter = stored("a", Some(1));
    mail.push(letter.clone());
    let d = seeded(&mail);
    let mut c = d.client().await;
    let refused = |r: CommandResult| {
        matches!(&r, CommandResult::Error { message }
            if message.contains("1000 messages for one recipient"))
    };
    let send_to_full = Command::MailboxSend {
        to: to("a"),
        msg: msg("s", "b"),
    };
    assert!(refused(call(&mut c, send_to_full).await));
    assert!(refused(call(&mut c, replay(&letter.id, false)).await));
    assert_eq!(health(&mut c).await.mailbox.pending, 1000);
    send(&mut c, "other", "fits").await;
}

#[tokio::test]
async fn preview_reclaims_like_a_live_replay() {
    // Three seconds short of the age at which it is pruned.
    let letter = stored("a", Some(7 * 24 * 60 * 60 - 3));
    let d = seeded(std::slice::from_ref(&letter));
    let mut c = d.client().await;
    let first = call(&mut c, replay(&letter.id, true)).await;
    assert!(!is_error(&first), "{first:?}");
    let deadline = Instant::now() + LIMIT;
    while !is_error(&call(&mut c, replay(&letter.id, true)).await) {
        assert!(
            Instant::now() < deadline,
            "preview never saw the letter age out"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn replay_to_an_invalid_stored_name_is_refused() {
    let letter = stored("a\tb", Some(1));
    let d = seeded(std::slice::from_ref(&letter));
    let mut c = d.client().await;
    for dry_run in [true, false] {
        let r = call(&mut c, replay(&letter.id, dry_run)).await;
        assert!(
            matches!(&r, CommandResult::Error { message }
                if message.contains("recipient name is invalid")),
            "{r:?}"
        );
    }
    assert_eq!(health(&mut c).await.mailbox.pending, 0);
    let purge = Command::MailboxDeadLetterPurge { agent: None };
    assert_eq!(
        call(&mut c, purge).await,
        CommandResult::MailPurged { removed: 1 }
    );
}
