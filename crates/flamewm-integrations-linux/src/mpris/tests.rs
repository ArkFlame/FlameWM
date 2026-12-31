use super::*;
use flamewm_api::ports::FdEvents;

/// A `NameOwnerChanged` the bus daemon itself sent: the only sender the provider trusts.
fn owner_changed_signal(path: &str, interface: &str, member: &str) -> Message {
    let mut signal = Message::new_signal(path, interface, member).expect("valid signal header");
    signal.append_items(&[
        MessageItem::Str("org.mpris.MediaPlayer2.test".to_owned()),
        MessageItem::Str(String::new()),
        MessageItem::Str(":1.42".to_owned()),
    ]);
    signal.set_sender(Some(
        dbus::strings::BusName::new(DBUS_SERVICE).expect("valid bus name"),
    ));
    signal
}

fn stage_player(provider: &mut MprisProvider, serial: u32, bus: &str, playback: &str) {
    let owner = format!(":1.{serial}");
    provider.owners.insert(bus.to_owned(), owner.clone());
    provider
        .pending_players
        .insert(bus.to_owned(), PendingPlayer::default());
    let reply = |interface: &'static str, entry: (&str, MessageItem)| {
        let (key, value) = entry;
        let dict = MessageItem::new_dict(vec![(
            MessageItem::Str(key.to_owned()),
            MessageItem::Variant(Box::new(value)),
        )])
        .expect("valid property dict");
        (interface, dict)
    };
    let replies = [
        reply(
            MPRIS_ROOT_INTERFACE,
            ("Identity", MessageItem::Str(bus.to_owned())),
        ),
        reply(
            MPRIS_PLAYER_INTERFACE,
            ("PlaybackStatus", MessageItem::Str(playback.to_owned())),
        ),
    ];
    for (offset, (interface, dict)) in replies.into_iter().enumerate() {
        let serial = serial * 10 + offset as u32;
        provider.pending.insert(
            serial,
            PendingRequest::Properties {
                player: bus.to_owned(),
                interface,
                owner: owner.clone(),
            },
        );
        provider
            .apply(Incoming::Reply {
                serial,
                is_error: false,
                items: vec![dict],
            })
            .expect("property reply applies");
    }
}

#[test]
fn change_made_inside_on_ready_is_reported_by_next_reconcile_once() {
    // Real session bus is required for the pump; no message is sent by this test.
    let mut provider = MprisProvider::connect().expect("session bus for MPRIS pump");
    stage_player(&mut provider, 1, "org.mpris.MediaPlayer2.paused", "Paused");
    stage_player(
        &mut provider,
        2,
        "org.mpris.MediaPlayer2.playing",
        "Playing",
    );

    // Aggregate sequence: provider.on_ready() then provider.reconcile().
    provider.on_ready().expect("on_ready");
    assert!(
        provider.reconcile(),
        "selection change produced inside on_ready must be reported"
    );
    assert!(
        !provider.reconcile(),
        "change must be reported exactly once"
    );

    let snapshot = provider.snapshot();
    assert_eq!(
        snapshot.availability,
        flamewm_api::system::ServiceAvailability::Available
    );
    assert_eq!(snapshot.playback, PlaybackState::Playing);
    assert_eq!(snapshot.active_bus_name, "org.mpris.MediaPlayer2.playing");
    assert_ne!(snapshot.generation, 0);
}

#[test]
fn absent_session_bus_arms_no_reactor_timer() {
    let provider = offline_provider_for_test();
    assert!(!provider.is_connected());
    assert_eq!(provider.players.len(), 0);
    assert_eq!(provider.next_retry_in(Instant::now()), None);
}

#[test]
fn stale_properties_error_from_replaced_owner_keeps_new_owner_slot() {
    let mut provider = offline_provider_for_test();
    let bus = "org.mpris.MediaPlayer2.restarted";
    provider.owners.insert(bus.to_owned(), ":1.2".to_owned());
    provider.pending_players.insert(
        bus.to_owned(),
        PendingPlayer {
            since: Some(Instant::now()),
            ..PendingPlayer::default()
        },
    );
    provider.pending.insert(
        7,
        PendingRequest::Properties {
            player: bus.to_owned(),
            interface: MPRIS_ROOT_INTERFACE,
            owner: ":1.1".to_owned(),
        },
    );
    provider
        .apply(Incoming::Reply {
            serial: 7,
            is_error: true,
            items: Vec::new(),
        })
        .expect("error reply applies");
    assert!(
        !provider.pending.contains_key(&7),
        "the answered serial must be forgotten"
    );
    assert!(
        provider.pending_players.contains_key(bus),
        "the replaced owner's error must not free the new owner's slot"
    );
}

#[test]
fn properties_error_from_current_owner_frees_its_slot() {
    let mut provider = offline_provider_for_test();
    let bus = "org.mpris.MediaPlayer2.current";
    provider.owners.insert(bus.to_owned(), ":1.3".to_owned());
    provider
        .pending_players
        .insert(bus.to_owned(), PendingPlayer::default());
    provider.pending.insert(
        8,
        PendingRequest::Properties {
            player: bus.to_owned(),
            interface: MPRIS_PLAYER_INTERFACE,
            owner: ":1.3".to_owned(),
        },
    );
    provider
        .apply(Incoming::Reply {
            serial: 8,
            is_error: true,
            items: Vec::new(),
        })
        .expect("error reply applies");
    assert!(!provider.pending_players.contains_key(bus));
}

const OFFLINE_CHILD_ENV: &str = "FLAMEWM_MPRIS_ABSENT_BUS_CHILD";

/// Builds an offline provider without touching the environment of other tests.
fn offline_provider_for_test() -> MprisProvider {
    let dormant = DormantWatch::new().expect("socketpair");
    MprisProvider {
        pump: None,
        dead_pump: None,
        dormant,
        wanted: false,
        retry_at: None,
        failures: 0,
        controller: MprisController::default(),
        matches: Vec::new(),
        players: BTreeMap::new(),
        owners: BTreeMap::new(),
        pending_players: BTreeMap::new(),
        pending: BTreeMap::new(),
        state: MprisProviderState::Disconnected,
        changed_pending: false,
        revision: 0,
        snapshot_cache: RefCell::new(None),
    }
}

#[test]
fn retry_schedule_doubles_from_floor_and_stops_at_cap() {
    assert_eq!(retry_delay(1), RETRY_FLOOR);
    assert_eq!(retry_delay(2), RETRY_FLOOR * 2);
    assert_eq!(retry_delay(3), RETRY_FLOOR * 4);
    assert_eq!(retry_delay(9), RETRY_CAP, "2s * 2^8 exceeds the 300s cap");
    assert_eq!(retry_delay(u32::MAX), RETRY_CAP, "no overflow at any count");
    assert_eq!(retry_delay(0), RETRY_FLOOR, "zero failures is the floor");
}

#[test]
fn unwanted_offline_provider_arms_no_retry() {
    let mut provider = offline_provider_for_test();
    provider.schedule_retry();
    assert_eq!(provider.next_retry_in(Instant::now()), None);
    assert!(!provider.retry_if_due(Instant::now() + RETRY_CAP));
}

#[test]
fn wanted_offline_provider_retries_after_backoff_not_before() {
    let mut provider = offline_provider_for_test();
    provider.wanted = true;
    provider.schedule_retry();
    let now = Instant::now();
    let wait = provider
        .next_retry_in(now)
        .expect("wanted and offline must arm a reconnect");
    assert!(wait <= RETRY_FLOOR && wait > Duration::ZERO);
    assert!(
        !provider.retry_if_due(now),
        "a retry before its deadline must not attempt a connect"
    );
    assert_eq!(provider.failures, 1);
    assert!(provider.next_retry_in(now).is_some(), "still armed");
}

#[test]
fn absent_session_bus_starts_offline_without_error() {
    if std::env::var_os(OFFLINE_CHILD_ENV).is_some() {
        let mut provider =
            MprisProvider::connect().expect("absent session bus must not fail connect");
        assert!(!provider.is_connected());
        assert_eq!(provider.state(), MprisProviderState::Disconnected);
        assert!(provider.next_retry_in(Instant::now()).is_none());
        let watch = provider.watch();
        assert!(watch.fd >= 0, "reactor registration needs a real fd");
        assert_eq!(watch.events, FdEvents::READABLE);
        provider.start().expect("start is deferred while offline");
        assert_eq!(provider.state(), MprisProviderState::Disconnected);
        assert_eq!(provider.on_ready().expect("offline on_ready is a no-op"), 0);
        assert!(!provider.reconcile(), "no snapshot change while offline");
        let snapshot = provider.snapshot();
        let error = provider
            .perform_action(
                SystemAction::PlayPause {
                    bus_name: "x".into(),
                },
                &snapshot,
            )
            .expect_err("actions must not silently succeed offline");
        assert_eq!(error.code, ErrorCode::Unavailable);
        provider.stop();
        return;
    }
    let exe = std::env::current_exe().expect("test binary path");
    let status = std::process::Command::new(exe)
        .args([
            "--exact",
            "mpris::tests::absent_session_bus_starts_offline_without_error",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(OFFLINE_CHILD_ENV, "1")
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            "unix:path=/nonexistent/flamewm-test-bus",
        )
        .status()
        .expect("spawn offline child");
    assert!(status.success(), "offline child failed: {status}");
}

#[test]
fn owner_change_requires_exact_signal_header() {
    let owners = BTreeMap::new();
    let incoming = parse_message(
        &owner_changed_signal(DBUS_ROOT, DBUS_INTERFACE, NAME_OWNER_CHANGED),
        &owners,
    );
    assert!(matches!(
        incoming,
        Some(Ok(Incoming::OwnerChanged { name, new_owner, .. }))
            if name == "org.mpris.MediaPlayer2.test" && new_owner == ":1.42"
    ));

    for (path, interface, member) in [
        ("/wrong", DBUS_INTERFACE, NAME_OWNER_CHANGED),
        (DBUS_ROOT, "org.example.Other", NAME_OWNER_CHANGED),
        (DBUS_ROOT, DBUS_INTERFACE, "Other"),
    ] {
        assert!(parse_message(&owner_changed_signal(path, interface, member), &owners).is_none());
    }

    // The same body addressed to this connection by a peer carries that peer's sender, so it
    // must not drop a player.
    let mut spoof = owner_changed_signal(DBUS_ROOT, DBUS_INTERFACE, NAME_OWNER_CHANGED);
    spoof.set_sender(Some(
        dbus::strings::BusName::new(":1.99").expect("valid bus name"),
    ));
    assert!(parse_message(&spoof, &owners).is_none());
}

#[test]
fn metadata_replacement_clears_title_and_artist_it_omits() {
    let mut info = PlayerInfo {
        bus_name: "org.mpris.MediaPlayer2.a".to_owned(),
        identity: "a".to_owned(),
        track_title: "Old title".to_owned(),
        artist: "Old artist".to_owned(),
        playback: PlaybackState::Playing,
        can_play: true,
        can_pause: true,
        can_next: true,
        can_previous: true,
    };
    let without_text = MessageItem::new_dict(vec![(
        MessageItem::Str("mpris:trackid".to_owned()),
        MessageItem::Variant(Box::new(MessageItem::Str("/track/2".to_owned()))),
    )])
    .expect("valid metadata dict");
    let mut changes = PropertyChanges::default();
    parse_metadata(&without_text, &mut changes).expect("metadata without text parses");
    apply_changes(&mut info, changes);
    assert_eq!(info.track_title, "");
    assert_eq!(info.artist, "");

    let with_title = MessageItem::new_dict(vec![(
        MessageItem::Str("xesam:title".to_owned()),
        MessageItem::Variant(Box::new(MessageItem::Str("New title".to_owned()))),
    )])
    .expect("valid metadata dict");
    let mut changes = PropertyChanges::default();
    parse_metadata(&with_title, &mut changes).expect("metadata with title parses");
    apply_changes(&mut info, changes);
    assert_eq!(info.track_title, "New title");
    assert_eq!(info.artist, "");
}

#[test]
fn plain_string_artist_is_kept_instead_of_rejecting_the_metadata() {
    let metadata = MessageItem::new_dict(vec![(
        MessageItem::Str("xesam:artist".to_owned()),
        MessageItem::Variant(Box::new(MessageItem::Str("Solo artist".to_owned()))),
    )])
    .expect("valid metadata dict");
    let mut changes = PropertyChanges::default();
    parse_metadata(&metadata, &mut changes).expect("string artist parses");
    assert_eq!(changes.artist.as_deref(), Some("Solo artist"));
}

/// Opens a Properties slot for `bus`, owned by `owner`, whose two requests (serials `base` and
/// `base + 1`) are still in flight and that was opened `age` ago.
fn open_slot(provider: &mut MprisProvider, bus: &str, owner: &str, base: u32, age: Duration) {
    provider.owners.insert(bus.to_owned(), owner.to_owned());
    provider.pending_players.insert(
        bus.to_owned(),
        PendingPlayer {
            since: Some(Instant::now().checked_sub(age).unwrap()),
            ..PendingPlayer::default()
        },
    );
    for (serial, interface) in [
        (base, MPRIS_ROOT_INTERFACE),
        (base + 1, MPRIS_PLAYER_INTERFACE),
    ] {
        provider.pending.insert(
            serial,
            PendingRequest::Properties {
                player: bus.to_owned(),
                interface,
                owner: owner.to_owned(),
            },
        );
    }
}

#[test]
fn expired_slot_forgets_its_requests_and_leaves_fresh_slots_alone() {
    let mut provider = offline_provider_for_test();
    let hung = "org.mpris.MediaPlayer2.hung";
    let busy = "org.mpris.MediaPlayer2.busy";
    open_slot(
        &mut provider,
        hung,
        ":1.1",
        11,
        PENDING_PLAYER_TIMEOUT + Duration::from_secs(1),
    );
    open_slot(&mut provider, busy, ":1.2", 21, Duration::ZERO);

    provider.expire_pending_players(Instant::now());

    assert!(
        !provider.pending_players.contains_key(hung),
        "expired slot must free the player-cap entry"
    );
    assert!(
        !provider.pending.contains_key(&11) && !provider.pending.contains_key(&12),
        "serials of the expired slot must be forgotten so late replies cannot fill a newer slot"
    );
    assert!(
        provider.pending_players.contains_key(busy),
        "a slot inside the timeout must survive"
    );
    assert!(provider.pending.contains_key(&21) && provider.pending.contains_key(&22));
}

#[test]
fn player_re_requested_after_timeout_appears_and_late_reply_is_ignored() {
    let mut provider = offline_provider_for_test();
    let bus = "org.mpris.MediaPlayer2.slow";
    open_slot(
        &mut provider,
        bus,
        ":1.1",
        11,
        PENDING_PLAYER_TIMEOUT + Duration::from_secs(1),
    );
    provider.expire_pending_players(Instant::now());

    // The first answer arrives after the slot expired. It must not reopen the player.
    provider
        .apply(Incoming::Reply {
            serial: 11,
            is_error: false,
            items: Vec::new(),
        })
        .expect("late reply is ignored, not an error");
    assert!(!provider.players.contains_key(bus));
    assert!(!provider.pending_players.contains_key(bus));

    // The re-request is answered with fresh serials and the player appears.
    stage_player(&mut provider, 2, bus, "Playing");
    assert!(provider.reconcile());
    let snapshot = provider.snapshot();
    assert_eq!(snapshot.active_bus_name, bus);
    assert_eq!(snapshot.playback, PlaybackState::Playing);
}

#[test]
fn owner_replacement_drops_previous_owner_metadata_until_new_owner_answers() {
    let mut provider = offline_provider_for_test();
    let bus = "org.mpris.MediaPlayer2.restarted";
    stage_player(&mut provider, 1, bus, "Playing");
    assert!(provider.reconcile());
    assert_eq!(provider.snapshot().active_bus_name, bus);

    // The player restarted under a new unique name. Offline, the re-request cannot be sent and
    // returns an error; the old metadata must be gone either way.
    let _ = provider.apply_owner_changed(bus.to_owned(), ":1.1".to_owned(), ":1.9".to_owned());
    assert!(!provider.players.contains_key(bus));
    provider.reconcile();
    let snapshot = provider.snapshot();
    assert_eq!(
        snapshot.availability,
        flamewm_api::system::ServiceAvailability::Unavailable
    );
    assert_eq!(snapshot.active_bus_name, "");
}
