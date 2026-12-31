use super::*;

#[test]
fn losing_the_name_then_its_release_retries_reacquisition() {
    let owned = ProviderState::Owned;
    // A rival requested the name with REPLACE_EXISTING: NameLost arrives while we own it.
    let lost = name_state_after(owned, NameEvent::Lost);
    assert_eq!(lost, ProviderState::Unavailable);
    // A handover between two non-empty owners is the same loss, reported via NameOwnerChanged.
    let handed_over = name_state_after(
        owned,
        NameEvent::OwnerChanged {
            old: ":1.10",
            new: ":1.42",
        },
    );
    assert_eq!(handed_over, ProviderState::Unavailable);
    // While unavailable, the rival's exit releases the name: that is the retry trigger.
    assert!(!retries_name(lost, false));
    assert!(retries_name(lost, true));
    // Owned never retries, and acquisition (empty old owner) does not flip state.
    assert!(!retries_name(owned, true));
    assert_eq!(
        name_state_after(
            ProviderState::Stopped,
            NameEvent::OwnerChanged {
                old: "",
                new: ":1.7",
            },
        ),
        ProviderState::Stopped
    );
    assert_eq!(
        name_state_after(
            owned,
            NameEvent::OwnerChanged {
                old: "",
                new: ":1.7",
            },
        ),
        owned
    );
    // Release by the rival (new owner empty) must not itself change ownership; it only sets name_freed.
    assert_eq!(
        name_state_after(
            lost,
            NameEvent::OwnerChanged {
                old: ":1.42",
                new: "",
            },
        ),
        lost
    );
}

#[test]
fn history_saves_are_debounced_to_one_deadline_per_burst() {
    let start = Instant::now();
    let interval = Duration::from_millis(250);
    let mut deadline = None;

    // A clean history never arms a save.
    arm_save_deadline(&mut deadline, false, start, interval);
    assert_eq!(deadline, None);

    // The first change arms it; later changes in the burst keep the first deadline.
    arm_save_deadline(&mut deadline, true, start, interval);
    assert_eq!(deadline, Some(start + interval));
    arm_save_deadline(
        &mut deadline,
        true,
        start + Duration::from_millis(100),
        interval,
    );
    assert_eq!(deadline, Some(start + interval));
}

#[test]
fn exact_repeat_keeps_the_decoded_icon_of_the_live_toast() {
    let mut inbox = Inbox::new(NotificationHistory::new(10));
    inbox.notify("app", "same", 1);
    let id = *inbox.notifications.keys().next().expect("first toast");
    inbox.notifications.get_mut(&id).unwrap().view.image = Some(NotificationImage {
        width: 1,
        height: 1,
        rgba: vec![9, 9, 9, 255].into(),
    });
    // The repeat carries no image hint, so nothing new is queued; the decoded icon must survive.
    inbox.notify("app", "same", 1);
    assert_eq!(inbox.notifications.len(), 1, "exact repeat coalesces");
    assert_eq!(
        inbox.notifications[&id]
            .view
            .image
            .as_ref()
            .map(|image| image.rgba.to_vec()),
        Some(vec![9, 9, 9, 255]),
        "the coalesced toast keeps its decoded icon"
    );
}

fn item_message(item: MessageItem) -> Message {
    let mut message = Message::new_signal(NOTIFICATIONS_PATH, NOTIFICATIONS_INTERFACE, "Test")
        .expect("test message");
    message.append_items(&[item]);
    message
}

fn hints(items: Vec<(String, MessageItem)>) -> Message {
    item_message(MessageItem::from_dict(items.into_iter().map(Ok::<_, ()>)).unwrap())
}

#[test]
fn urgency_progress_and_timeout_hints_are_bounded() {
    let dict = hints(vec![
        ("urgency".to_owned(), MessageItem::Byte(2)),
        ("value".to_owned(), MessageItem::Int32(55)),
        ("transient".to_owned(), MessageItem::Bool(true)),
        ("resident".to_owned(), MessageItem::Bool(true)),
    ]);
    assert_eq!(
        parse_hints(dict.iter_init().recurse(ArgType::Array).unwrap()),
        Hints {
            urgency: NotificationUrgency::Critical,
            progress: Some(55),
            transient: true,
            resident: true,
            image: None,
            image_path: None,
            desktop_entry: None,
        }
    );
    let out_of_range = hints(vec![("value".to_owned(), MessageItem::Int32(101))]);
    assert_eq!(
        parse_hints(out_of_range.iter_init().recurse(ArgType::Array).unwrap()).progress,
        None
    );
    assert_eq!(
        expiration(i32::MAX, NotificationUrgency::Normal),
        Some(MAX_TIMEOUT)
    );
    assert_eq!(expiration(0, NotificationUrgency::Normal), None);
    assert_eq!(
        expiration(-1, NotificationUrgency::Normal),
        Some(DEFAULT_TIMEOUT)
    );
    assert_eq!(
        expiration(500, NotificationUrgency::Normal),
        Some(Duration::from_millis(500))
    );
}

#[test]
fn image_data_is_downscaled_once_to_icon_edge() {
    // 96x2 RGB: step 2 gives 48x1, sampling every other column.
    let mut data = Vec::new();
    for x in 0..96u32 {
        data.extend_from_slice(&[x as u8, 0, 0]);
    }
    let image = downscale_to_icon(96, 1, 3, 96 * 3, &data).expect("valid image");
    assert_eq!((image.width, image.height), (48, 1));
    assert_eq!(image.rgba.len(), 48 * 4);
    assert_eq!(&image.rgba[..4], &[0, 0, 0, 255]);
    assert_eq!(&image.rgba[4..8], &[2, 0, 0, 255]);

    // Small RGBA images are kept at native size and keep their alpha.
    let small = downscale_to_icon(1, 1, 4, 4, &[9, 8, 7, 6]).expect("valid image");
    assert_eq!(&small.rgba[..], &[9u8, 8, 7, 6]);
    assert!(downscale_to_icon(0, 1, 4, 4, &[]).is_none());
    assert!(downscale_to_icon(1, 1, 2, 2, &[0, 0]).is_none());
}

#[test]
fn hint_scan_ignores_entries_past_its_window() {
    // A peer padding the hint dict cannot push the scan past MAX_HINT_ENTRIES; a hint after the
    // window is never read.
    let mut items: Vec<(String, MessageItem)> = (0..MAX_HINT_ENTRIES)
        .map(|index| (format!("x-filler-{index}"), MessageItem::Bool(false)))
        .collect();
    items.push(("urgency".to_owned(), MessageItem::Byte(2)));
    let dict = hints(items);
    assert_eq!(
        parse_hints(dict.iter_init().recurse(ArgType::Array).unwrap()).urgency,
        NotificationUrgency::Normal
    );
}

#[test]
fn image_data_hint_rejects_oversized_and_mismatched_payloads() {
    let image = |width: i32, height: i32, stride: i32, bytes: usize| {
        MessageItem::Struct(vec![
            MessageItem::Int32(width),
            MessageItem::Int32(height),
            MessageItem::Int32(stride),
            MessageItem::Bool(true),
            MessageItem::Int32(8),
            MessageItem::Int32(4),
            MessageItem::new_array((0..bytes).map(|_| MessageItem::Byte(0)).collect())
                .expect("bytes"),
        ])
    };
    let decode =
        |item| RawImage::read(&mut item_message(item).iter_init()).and_then(RawImage::decode);
    let accepted = decode(image(2, 2, 8, 16)).expect("2x2 RGBA");
    assert_eq!(
        (accepted.width, accepted.height, accepted.rgba.len()),
        (2, 2, 16)
    );
    assert!(decode(image(513, 1, 2052, 2052)).is_none());
    assert!(decode(image(2, 2, 8, 15)).is_none());
    assert!(decode(MessageItem::Str("x".to_owned())).is_none());
}

#[test]
fn icon_name_precedence_is_image_path_then_app_icon_then_desktop_entry() {
    let base = Hints {
        urgency: NotificationUrgency::Normal,
        progress: None,
        transient: false,
        resident: false,
        image: None,
        image_path: None,
        desktop_entry: Some("org.example.App"),
    };
    assert_eq!(icon_name_for(&base, "mail").as_deref(), Some("mail"));
    let with_path = Hints {
        image_path: Some("camera-photo"),
        ..base
    };
    assert_eq!(
        icon_name_for(&with_path, "mail").as_deref(),
        Some("camera-photo")
    );
    assert_eq!(icon_name_for(&base, "").as_deref(), Some("org.example.App"));
    let absolute = Hints {
        image_path: Some("/tmp/x.png"),
        ..base
    };
    assert_eq!(icon_name_for(&absolute, "mail").as_deref(), Some("mail"));
}

/// Stored-deflate RGBA PNG whose pixels are all opaque grey, for `image-path` tests.
fn png_fixture(width: u32, height: u32) -> Vec<u8> {
    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for byte in bytes {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
            }
        }
        !crc
    }
    fn chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
        out.extend_from_slice(&u32::try_from(data.len()).unwrap().to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
    }
    let mut raw = Vec::new();
    for _ in 0..height {
        raw.push(0);
        raw.extend(std::iter::repeat_n(0x80u8, width as usize * 4));
    }
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::none());
    std::io::Write::write_all(&mut encoder, &raw).unwrap();
    let idat = encoder.finish().unwrap();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut out, *b"IHDR", &ihdr);
    chunk(&mut out, *b"IDAT", &idat);
    chunk(&mut out, *b"IEND", &[]);
    out
}

#[test]
fn image_path_decodes_a_bounded_png_downscaled_once() {
    let dir = std::env::temp_dir().join(format!("flamewm-nf-image-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let wide = dir.join("wide.png");
    std::fs::write(&wide, png_fixture(96, 2)).unwrap();
    let image = image_path_hint(wide.to_str().unwrap()).expect("96x2 png decodes");
    assert_eq!(
        (image.width, image.height),
        (48, 1),
        "one step of 2 per axis"
    );
    assert_eq!(image.rgba.len(), 48 * 4);
    assert!(image_path_hint(&format!("file://{}", wide.display())).is_some());
    assert!(
        image_path_hint("camera-photo").is_none(),
        "names use the icon theme"
    );
    assert!(image_path_hint("relative/x.png").is_none());
    assert!(
        image_path_hint("/dev/null").is_none(),
        "only regular files are read"
    );
    assert!(image_path_hint(dir.join("missing.png").to_str().unwrap()).is_none());
    let text = dir.join("text.png");
    std::fs::write(&text, b"plain text that is not a png file at all").unwrap();
    assert!(image_path_hint(text.to_str().unwrap()).is_none());
    let too_wide = dir.join("too-wide.png");
    std::fs::write(&too_wide, png_fixture(513, 1)).unwrap();
    assert!(image_path_hint(too_wide.to_str().unwrap()).is_none());
    let fifo = dir.join("swapped.png");
    rustix::fs::mkfifoat(
        rustix::fs::CWD,
        fifo.as_path(),
        rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
    )
    .unwrap();
    assert!(
        image_path_hint(fifo.to_str().unwrap()).is_none(),
        "a FIFO is refused without blocking in open"
    );
    let link = dir.join("linked.png");
    std::os::unix::fs::symlink(&wide, &link).unwrap();
    assert!(
        image_path_hint(link.to_str().unwrap()).is_some(),
        "a symlink to a regular image resolves and decodes"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn action_keys_and_labels_are_length_bounded() {
    let long_key = "k".repeat(MAX_ACTION_KEY_BYTES + 1);
    let label = "é".repeat(200);
    let (actions, default_action) =
        parse_actions([long_key.as_str(), "dropped", "ok", label.as_str()].into_iter());
    assert!(!default_action);
    assert_eq!(actions.len(), 1, "over-long key is dropped, not truncated");
    assert_eq!(actions[0].key, "ok");
    assert!(actions[0].label.len() <= MAX_ACTION_LABEL_BYTES);
    assert!(
        actions[0].label.chars().all(|c| c == 'é'),
        "cut on a char boundary"
    );
}

#[test]
fn percent_decode_handles_file_uri_escapes() {
    assert_eq!(
        percent_decode("/a%20b/c.png").as_deref(),
        Some("/a b/c.png")
    );
    assert_eq!(percent_decode("/a%2"), None);
    assert_eq!(percent_decode("/a%zz"), None);
}

#[test]
fn expire_timeout_follows_urgency_policy() {
    // Critical never auto-expires, even with an explicit timeout.
    assert_eq!(expiration(-1, NotificationUrgency::Critical), None);
    assert_eq!(expiration(4000, NotificationUrgency::Critical), None);
    // Low urgency defaults shorter than normal; an explicit timeout is honored.
    assert_eq!(
        expiration(-1, NotificationUrgency::Low),
        Some(LOW_URGENCY_TIMEOUT)
    );
    assert_eq!(
        expiration(9000, NotificationUrgency::Low),
        Some(Duration::from_secs(9))
    );
}

#[test]
fn close_reason_codes_match_the_spec() {
    assert_eq!(NotificationCloseReason::Expired.wire_value(), 1);
    assert_eq!(NotificationCloseReason::Dismissed.wire_value(), 2);
    assert_eq!(NotificationCloseReason::Closed.wire_value(), 3);
    assert_eq!(NotificationCloseReason::Undefined.wire_value(), 4);
}

#[test]
fn actions_parse_pairs_with_default_and_visible_cap() {
    let items = [
        "default", "Open", "reply", "Reply", "a", "A", "b", "B", "c", "C", "dangling",
    ];
    let (actions, default_action) = parse_actions(items.into_iter());
    assert!(default_action);
    let keys: Vec<_> = actions.iter().map(|action| action.key.as_str()).collect();
    assert_eq!(keys, ["reply", "a", "b"]);
    assert_eq!(actions[0].label, "Reply");

    let view = NotificationView {
        id: 1,
        app_name: String::new(),
        app_key: None,
        summary: String::new(),
        body: String::new(),
        urgency: NotificationUrgency::Normal,
        progress: None,
        actions,
        default_action,
        image: None,
        icon_name: None,
    };
    assert!(action_advertised(&view, "default"));
    assert!(action_advertised(&view, "b"));
    assert!(
        !action_advertised(&view, "c"),
        "hidden fourth action is not invokable"
    );
    assert!(!action_advertised(&view, "missing"));
}

#[test]
fn markup_is_reduced_to_safe_plain_text() {
    assert_eq!(
        sanitize_markup("<b>bold</b> <i>it</i> <u>u</u>"),
        "bold it u"
    );
    assert_eq!(
        sanitize_markup(r#"<a href="javascript:alert(1)">link</a>"#),
        "link"
    );
    assert_eq!(sanitize_markup("<img src=x onerror=y>x"), "x");
    assert_eq!(
        sanitize_markup("a &amp; b &lt;c&gt; &quot;q&quot; &#65;&#x42;"),
        "a & b <c> \"q\" AB"
    );
    // Entities decode to text only; decoded markup is never re-parsed.
    assert_eq!(sanitize_markup("&lt;script&gt;"), "<script>");
    assert_eq!(sanitize_markup("1 < 2 and 3 > 2"), "1 < 2 and 3 > 2");
    assert_eq!(sanitize_markup("line<br>two"), "line\ntwo");
    assert_eq!(sanitize_markup("unterminated <b"), "unterminated <b");
    // Control characters and unknown names stay literal instead of decoding.
    assert_eq!(sanitize_markup("&#0;&unknown;"), "&#0;&unknown;");
}

#[test]
fn image_hint_caps_are_checked_before_decode() {
    // 2x2 RGBA with a matching rowstride and byte count is accepted.
    assert!(image_data_within_caps(2, 2, 8, 8, 4, 16));
    assert!(!image_data_within_caps(513, 1, 2052, 8, 4, 2052));
    assert!(
        !image_data_within_caps(2, 2, 8, 16, 4, 16),
        "only 8-bit samples"
    );
    assert!(
        !image_data_within_caps(2, 2, 8, 8, 2, 16),
        "only RGB or RGBA"
    );
    assert!(
        !image_data_within_caps(2, 2, 8, 8, 4, 15),
        "byte count mismatch"
    );
    assert!(
        !image_data_within_caps(2, 2, 7, 8, 4, 14),
        "rowstride too small"
    );
    assert!(!image_data_within_caps(
        512,
        512,
        2048,
        8,
        4,
        512 * 2048 + 1
    ));
    assert!(image_data_within_caps(512, 512, 2048, 8, 4, 512 * 2048));
    assert!(!image_data_within_caps(0, 2, 8, 8, 4, 0));
}

#[test]
fn id_allocation_wraps_without_reusing_live_ids() {
    let mut active = BTreeMap::new();
    active.insert(
        1,
        Notification {
            view: NotificationView {
                id: 1,
                app_name: String::new(),
                app_key: None,
                summary: String::new(),
                body: String::new(),
                urgency: NotificationUrgency::Normal,
                progress: None,
                actions: Vec::new(),
                default_action: false,
                image: None,
                icon_name: None,
            },
            sender: None,
            image_ticket: None,
            expires_at: None,
            resident: false,
            received_at_ms: 0,
        },
    );
    let mut next = u32::MAX;
    assert_eq!(allocate_id(&active, &mut next), Some(u32::MAX));
    assert_eq!(allocate_id(&active, &mut next), Some(2));
}

#[test]
fn next_deadline_coalesces_to_one_earliest_expiry_or_none() {
    let now = Instant::now();
    let empty: BTreeMap<u32, Notification> = BTreeMap::new();
    assert_eq!(
        earliest_deadline(empty.values()),
        None,
        "an empty list arms no timer"
    );
    let view = NotificationView {
        id: 0,
        app_name: String::new(),
        app_key: None,
        summary: String::new(),
        body: String::new(),
        urgency: NotificationUrgency::Normal,
        progress: None,
        actions: Vec::new(),
        default_action: false,
        image: None,
        icon_name: None,
    };
    let near = now + Duration::from_secs(3);
    let far = now + Duration::from_secs(6);
    let active = BTreeMap::from([
        (
            1,
            Notification {
                view: view.clone(),
                sender: None,
                image_ticket: None,
                expires_at: None,
                resident: false,
                received_at_ms: 0,
            },
        ),
        (
            2,
            Notification {
                view: view.clone(),
                sender: None,
                image_ticket: None,
                expires_at: Some(far),
                resident: false,
                received_at_ms: 0,
            },
        ),
        (
            3,
            Notification {
                view,
                sender: None,
                image_ticket: None,
                expires_at: Some(near),
                resident: false,
                received_at_ms: 0,
            },
        ),
    ]);
    assert_eq!(earliest_deadline(active.values()), Some(near));
}

#[test]
fn ui_queue_overflow_resets_to_authoritative_active_state() {
    let active = BTreeMap::from([(
        7,
        Notification {
            view: NotificationView {
                id: 7,
                app_name: "Files".to_owned(),
                app_key: None,
                summary: "Copying".to_owned(),
                body: "one file".to_owned(),
                urgency: NotificationUrgency::Normal,
                progress: Some(50),
                actions: Vec::new(),
                default_action: false,
                image: None,
                icon_name: None,
            },
            sender: None,
            image_ticket: None,
            expires_at: None,
            resident: false,
            received_at_ms: 0,
        },
    )]);
    let mut updates = VecDeque::from(vec![
        NotificationUiUpdate::Close {
            id: 1,
            reason: NotificationCloseReason::Closed,
        };
        MAX_UI_UPDATES
    ]);
    push_update(
        &mut updates,
        &active,
        NotificationUiUpdate::Close {
            id: 2,
            reason: NotificationCloseReason::Closed,
        },
    );
    assert_eq!(updates.len(), 1);
    assert_eq!(
        updates.front(),
        Some(&NotificationUiUpdate::Reset(vec![active[&7].view.clone()]))
    );
}

#[test]
fn close_signal_carries_id_and_standard_reason() {
    let signal = closed_signal(42, NotificationCloseReason::Expired);
    assert_eq!(signal.member().unwrap().to_string(), "NotificationClosed");
    assert_eq!(
        signal.get_items(),
        vec![MessageItem::UInt32(42), MessageItem::UInt32(1)]
    );
}

/// A notification whose sender declares the stable `desktop-entry` identity `key`.
fn identified_call(app: &str, key: &str, summary: &str, urgency: u8) -> Message {
    notify_call_with(
        app,
        summary,
        0,
        [
            ("urgency", MessageItem::Byte(urgency)),
            ("desktop-entry", MessageItem::Str(key.to_owned())),
        ],
    )
}

fn notify_call(app: &str, summary: &str, urgency: u8) -> Message {
    notify_call_with(app, summary, 0, [("urgency", MessageItem::Byte(urgency))])
}

fn notify_call_with<'a>(
    app: &str,
    summary: &str,
    replaces_id: u32,
    hints: impl IntoIterator<Item = (&'a str, MessageItem)>,
) -> Message {
    let mut call = Message::new_method_call(
        NOTIFICATIONS_SERVICE,
        NOTIFICATIONS_PATH,
        NOTIFICATIONS_INTERFACE,
        "Notify",
    )
    .expect("notify call");
    let hints = MessageItem::from_dict(
        hints
            .into_iter()
            .map(|(key, value)| Ok::<_, ()>((key.to_owned(), value))),
    )
    .expect("hints");
    // Replies need a non-zero serial, which a real bus assigns on send.
    call.set_serial(1);
    call.append_items(&[
        MessageItem::Str(app.to_owned()),
        MessageItem::UInt32(replaces_id),
        MessageItem::Str(String::new()),
        MessageItem::Str(summary.to_owned()),
        MessageItem::Str(String::new()),
        MessageItem::new_array(vec![MessageItem::Str("default".to_owned())]).expect("actions"),
        hints,
        MessageItem::Int32(-1),
    ]);
    call
}

/// A `Notify` call attributed to `sender`, as the bus would report it.
fn sender_notify(sender: &str, summary: &str) -> Message {
    let mut call = notify_call_with("mail", summary, 0, []);
    call.set_sender(Some(
        dbus::strings::BusName::new(sender).expect("valid sender name"),
    ));
    call
}

struct Inbox {
    notifications: BTreeMap<u32, Notification>,
    updates: VecDeque<NotificationUiUpdate>,
    next_id: u32,
    history: NotificationHistory,
    history_links: BTreeMap<u32, HistoryLink>,
    images: ImageWorker,
    inhibitions: Inhibitions,
}

impl Inbox {
    fn new(history: NotificationHistory) -> Self {
        Self {
            notifications: BTreeMap::new(),
            updates: VecDeque::new(),
            next_id: 1,
            history,
            history_links: BTreeMap::new(),
            images: ImageWorker::default(),
            inhibitions: Inhibitions::default(),
        }
    }

    fn notify(&mut self, app: &str, summary: &str, urgency: u8) -> MessageDisposition {
        self.call(&notify_call(app, summary, urgency))
    }

    fn call(&mut self, call: &Message) -> MessageDisposition {
        handle_message(
            call,
            &mut ProviderState::Owned,
            &mut self.notifications,
            &mut self.updates,
            &mut self.next_id,
            &mut self.history,
            &mut self.history_links,
            &mut self.images,
            &mut self.inhibitions,
            &mut Vec::new(),
            &mut false,
            Instant::now(),
        )
    }
}

#[test]
fn dnd_records_but_does_not_toast_until_critical() {
    let mut inbox = Inbox::new(NotificationHistory::new(10));
    inbox.history.set_dnd(true);

    assert!(matches!(
        inbox.notify("chat", "quiet", 1),
        MessageDisposition::Reply(_)
    ));
    assert_eq!(inbox.notifications.len(), 0);
    assert_eq!(inbox.updates.len(), 0);
    assert_eq!(inbox.history.len(), 1);

    inbox.notify("chat", "alarm", 2);
    assert_eq!(inbox.notifications.len(), 1);
    assert_eq!(inbox.updates.len(), 1);
    assert_eq!(inbox.history.len(), 2);
}

#[test]
fn muted_app_is_recorded_without_toast_even_when_critical() {
    let mut history = NotificationHistory::new(10);
    history.set_app_muted("spam", true);
    let mut inbox = Inbox::new(history);

    inbox.call(&identified_call("spam", "spam", "urgent", 2));
    assert_eq!(inbox.notifications.len(), 0);
    assert_eq!(inbox.history.len(), 1);
    assert!(inbox.history.groups()[0].muted);
}

#[test]
fn dnd_loop_of_one_sender_does_not_evict_other_history() {
    let mut inbox = Inbox::new(NotificationHistory::new(10));
    inbox.notify("mail", "hello", 1);
    inbox.history.set_dnd(true);
    for _ in 0..300 {
        inbox.notify("chat", "again", 1);
    }
    assert_eq!(
        inbox.history.len(),
        2,
        "one chat entry beside the mail entry"
    );
    assert!(
        inbox
            .history
            .entries()
            .any(|entry| entry.view.app_name == "mail"),
        "the other application's entry survives the loop"
    );
    assert_eq!(
        inbox.notifications.len(),
        1,
        "only the pre-DND toast is live"
    );
}

#[test]
fn muted_loop_repeats_fold_into_one_history_entry() {
    let mut history = NotificationHistory::new(10);
    history.set_app_muted("spam", true);
    let mut inbox = Inbox::new(history);
    for _ in 0..50 {
        inbox.call(&identified_call("spam", "spam", "same", 1));
    }
    assert_eq!(inbox.history.len(), 1);
    assert_eq!(inbox.notifications.len(), 0);
}

/// A `Notify` from connection `sender` for the source `app_key`, replacing `replaces_id`.
fn replace_call(sender: &str, app_key: &str, replaces_id: u32, summary: &str) -> Message {
    let mut call = notify_call_with(
        app_key,
        summary,
        replaces_id,
        [
            ("urgency", MessageItem::Byte(1)),
            ("desktop-entry", MessageItem::Str(app_key.to_owned())),
        ],
    );
    call.set_sender(Some(
        dbus::strings::BusName::new(sender).expect("valid sender name"),
    ));
    call
}

#[test]
fn muted_replacement_updates_its_history_entry_without_a_popup() {
    let mut history = NotificationHistory::new(10);
    history.set_app_muted("spam", true);
    let mut inbox = Inbox::new(history);

    let first = notify_id(inbox.call(&replace_call(":1.10", "spam", 0, "download 10%"))).unwrap();
    assert_eq!(inbox.history.len(), 1);
    let again =
        notify_id(inbox.call(&replace_call(":1.10", "spam", first, "download 90%"))).unwrap();

    assert_eq!(again, first, "a muted replacement keeps its id");
    assert_eq!(
        inbox.history.len(),
        1,
        "the entry is updated, not duplicated"
    );
    assert_eq!(
        inbox.history.entries().next().unwrap().view.summary,
        "download 90%"
    );
    assert!(inbox.notifications.is_empty());
    assert!(
        inbox.updates.is_empty(),
        "a muted source raises no popup or sound update"
    );
}

#[test]
fn muting_then_replacing_a_live_toast_hides_it_and_updates_history() {
    let mut inbox = Inbox::new(NotificationHistory::new(10));
    let id = notify_id(inbox.call(&replace_call(":1.10", "chat", 0, "one"))).unwrap();
    assert_eq!(inbox.notifications.len(), 1);
    inbox.history.set_app_muted("chat", true);

    let again = notify_id(inbox.call(&replace_call(":1.10", "chat", id, "two"))).unwrap();

    assert_eq!(again, id);
    assert!(
        inbox.notifications.is_empty(),
        "the muted replacement hides the toast"
    );
    assert_eq!(inbox.history.len(), 1);
    assert_eq!(inbox.history.entries().next().unwrap().view.summary, "two");
    assert!(matches!(
        inbox.updates.back(),
        Some(NotificationUiUpdate::Close { id: closed, .. }) if *closed == id
    ));
}

#[test]
fn replacing_a_live_toast_updates_its_entry_instead_of_adding_one() {
    let mut inbox = Inbox::new(NotificationHistory::new(10));
    let id = notify_id(inbox.call(&replace_call(":1.10", "mail", 0, "1 unread"))).unwrap();

    let again = notify_id(inbox.call(&replace_call(":1.10", "mail", id, "2 unread"))).unwrap();

    assert_eq!(again, id);
    assert_eq!(inbox.history.len(), 1);
    assert_eq!(
        inbox.history.entries().next().unwrap().view.summary,
        "2 unread"
    );
    assert_eq!(inbox.notifications[&id].view.summary, "2 unread");
}

#[test]
fn replacement_adds_an_entry_when_its_original_has_been_evicted() {
    let mut history = NotificationHistory::new(1);
    history.set_app_muted("spam", true);
    let mut inbox = Inbox::new(history);
    let first = notify_id(inbox.call(&replace_call(":1.10", "spam", 0, "one"))).unwrap();
    // A different source fills the only slot, evicting the muted entry.
    inbox.call(&replace_call(":1.11", "other", 0, "filler"));
    assert_eq!(inbox.history.len(), 1);

    let again = notify_id(inbox.call(&replace_call(":1.10", "spam", first, "two"))).unwrap();

    assert_eq!(again, first);
    assert_eq!(inbox.history.len(), 1, "still bounded at capacity");
    assert_eq!(inbox.history.entries().next().unwrap().view.summary, "two");
}

#[test]
fn muted_replacement_from_another_connection_is_a_new_entry() {
    let mut history = NotificationHistory::new(10);
    history.set_app_muted("spam", true);
    let mut inbox = Inbox::new(history);
    let first = notify_id(inbox.call(&replace_call(":1.10", "spam", 0, "one"))).unwrap();

    let other = notify_id(inbox.call(&replace_call(":1.11", "spam", first, "two"))).unwrap();

    assert_ne!(
        other, first,
        "only the connection that owns the id may replace it"
    );
    assert_eq!(inbox.history.len(), 2);
}

#[test]
fn muted_replacement_loop_keeps_one_entry_and_one_link() {
    let mut history = NotificationHistory::new(10);
    history.set_app_muted("spam", true);
    let mut inbox = Inbox::new(history);
    let mut id = notify_id(inbox.call(&replace_call(":1.10", "spam", 0, "0"))).unwrap();
    for step in 1..500 {
        let summary = step.to_string();
        id = notify_id(inbox.call(&replace_call(":1.10", "spam", id, &summary))).unwrap();
    }

    assert_eq!(inbox.history.len(), 1);
    assert_eq!(inbox.history.entries().next().unwrap().view.summary, "499");
    assert_eq!(inbox.history_links.len(), 1);
    assert_eq!(inbox.updates, VecDeque::new());
}

#[test]
fn history_links_stay_capped_at_the_history_capacity() {
    let mut history = NotificationHistory::new(10);
    history.set_app_muted("spam", true);
    let mut inbox = Inbox::new(history);
    for index in 0..(HISTORY_CAPACITY + 50) {
        inbox.call(&replace_call(":1.10", "spam", 0, &index.to_string()));
    }

    assert_eq!(inbox.history_links.len(), HISTORY_CAPACITY);
    assert_eq!(inbox.history.len(), 10);
}

#[test]
fn normal_notification_toasts_and_is_recorded_once() {
    let mut inbox = Inbox::new(NotificationHistory::new(10));
    inbox.notify("mail", "hello", 1);
    assert_eq!(inbox.notifications.len(), 1);
    assert_eq!(inbox.history.len(), 1);
    assert_eq!(
        inbox.history.entries().next().unwrap().view.summary,
        "hello"
    );
}

#[test]
fn transient_skips_history_and_markup_is_stripped_on_notify() {
    let mut inbox = Inbox::new(NotificationHistory::new(10));
    let transient = MessageItem::from_dict(
        vec![
            Ok::<_, ()>(("transient".to_owned(), MessageItem::Bool(true))),
            Ok(("resident".to_owned(), MessageItem::Bool(true))),
        ]
        .into_iter(),
    )
    .expect("hints");
    let mut call = Message::new_method_call(
        NOTIFICATIONS_SERVICE,
        NOTIFICATIONS_PATH,
        NOTIFICATIONS_INTERFACE,
        "Notify",
    )
    .expect("notify call");
    call.set_serial(1);
    call.append_items(&[
        MessageItem::Str("chat".to_owned()),
        MessageItem::UInt32(0),
        MessageItem::Str(String::new()),
        MessageItem::Str("<b>hi</b>".to_owned()),
        MessageItem::Str(String::new()),
        MessageItem::new_array(vec![
            MessageItem::Str("default".to_owned()),
            MessageItem::Str("Open".to_owned()),
        ])
        .expect("actions"),
        transient,
        MessageItem::Int32(-1),
    ]);
    assert!(matches!(
        handle_message(
            &call,
            &mut ProviderState::Owned,
            &mut inbox.notifications,
            &mut inbox.updates,
            &mut inbox.next_id,
            &mut inbox.history,
            &mut inbox.history_links,
            &mut inbox.images,
            &mut inbox.inhibitions,
            &mut Vec::new(),
            &mut false,
            Instant::now(),
        ),
        MessageDisposition::Reply(_)
    ));
    assert_eq!(inbox.history.len(), 0, "transient is not recorded");
    let view = &inbox.notifications[&1].view;
    assert_eq!(view.summary, "hi");
    assert!(inbox.notifications[&1].resident);
}

fn notify_id(disposition: MessageDisposition) -> Option<u32> {
    let MessageDisposition::Reply(reply) = disposition else {
        return None;
    };
    (reply.msg_type() == MessageType::MethodReturn).then(|| reply.read1::<u32>().expect("one id"))
}

#[test]
fn duplicate_id_matches_only_exact_content() {
    let view = NotificationView {
        id: 1,
        app_name: "mail".to_owned(),
        app_key: None,
        summary: "hello".to_owned(),
        body: "body".to_owned(),
        urgency: NotificationUrgency::Normal,
        progress: None,
        actions: Vec::new(),
        default_action: false,
        image: None,
        icon_name: None,
    };
    let notification = |view| Notification {
        view,
        sender: None,
        image_ticket: None,
        expires_at: None,
        resident: false,
        received_at_ms: 0,
    };
    let active = BTreeMap::from([(7, notification(view.clone()))]);
    assert_eq!(duplicate_id(&active, &view, None), Some(7));
    let mut different = view.clone();
    different.summary = "other".to_owned();
    assert_eq!(duplicate_id(&active, &different, None), None);
    different = view.clone();
    different.urgency = NotificationUrgency::Critical;
    assert_eq!(duplicate_id(&active, &different, None), None);
    different = view.clone();
    different.actions.push(NotificationAction {
        key: "open".to_owned(),
        label: "Open".to_owned(),
    });
    assert_eq!(duplicate_id(&active, &different, None), None);
    assert_eq!(duplicate_id(&BTreeMap::new(), &view, None), None);
}

#[test]
fn notify_coalesces_an_exact_duplicate_without_growing_the_queue() {
    let mut inbox = Inbox::new(NotificationHistory::new(10));
    let first = notify_id(inbox.notify("mail", "hello", 1)).expect("first reply");
    let again = notify_id(inbox.notify("mail", "hello", 1)).expect("duplicate reply");
    assert_eq!(again, first, "a duplicate keeps the original toast id");
    assert_eq!(inbox.notifications.len(), 1, "no second active toast");
    assert_eq!(inbox.updates.len(), 2, "both notifications are upserts");
    assert!(
        matches!(&inbox.updates[1], NotificationUiUpdate::Upsert(view) if view.id == first),
        "the repeat updates the existing toast"
    );
    let distinct = notify_id(inbox.notify("mail", "different", 1)).expect("distinct reply");
    assert_ne!(distinct, first, "different content gets a new toast");
    assert_eq!(inbox.notifications.len(), 2);
}

#[test]
fn duplicate_bypasses_the_active_queue_cap() {
    let mut inbox = Inbox::new(NotificationHistory::new(MAX_NOTIFICATIONS + 2));
    for index in 0..MAX_NOTIFICATIONS {
        let summary = format!("message {index}");
        assert!(
            notify_id(inbox.notify("mail", &summary, 1)).is_some(),
            "distinct notification {index} is accepted"
        );
    }
    assert_eq!(inbox.notifications.len(), MAX_NOTIFICATIONS);
    assert!(
        notify_id(inbox.notify("mail", "message 0", 1)).is_some(),
        "a duplicate must not be refused by the full queue"
    );
    assert_eq!(inbox.notifications.len(), MAX_NOTIFICATIONS);
}

#[test]
fn refused_notification_is_still_recorded_in_history() {
    let mut inbox = Inbox::new(NotificationHistory::new(MAX_NOTIFICATIONS + 2));
    for index in 0..MAX_NOTIFICATIONS {
        let summary = format!("message {index}");
        assert!(notify_id(inbox.notify("mail", &summary, 1)).is_some());
    }
    assert_eq!(inbox.history.len(), MAX_NOTIFICATIONS);
    assert!(
        notify_id(inbox.notify("chat", "refused", 1)).is_none(),
        "the full queue refuses a new toast"
    );
    assert_eq!(inbox.notifications.len(), MAX_NOTIFICATIONS);
    assert_eq!(inbox.history.len(), MAX_NOTIFICATIONS + 1);
    assert_eq!(
        inbox.history.entries().next().unwrap().view.summary,
        "refused"
    );
    assert!(
        notify_id(inbox.notify("chat", "refused", 1)).is_none(),
        "the repeat is refused again"
    );
    assert_eq!(
        inbox.history.len(),
        MAX_NOTIFICATIONS + 1,
        "an identical repeat of the newest entry is not stored twice"
    );
}

#[test]
fn oversized_text_is_cut_to_the_supported_size_not_refused() {
    let mut inbox = Inbox::new(NotificationHistory::new(10));
    let summary = "s".repeat(MAX_TEXT_BYTES + 100);
    assert!(notify_id(inbox.notify("mail", &summary, 1)).is_some());
    let shown = &inbox.notifications.values().next().unwrap().view;
    assert_eq!(shown.summary.len(), MAX_TEXT_BYTES);
    assert_eq!(inbox.history.len(), 1);
}

#[test]
fn suppressed_and_over_cap_notifications_do_not_submit_images() {
    let mut inbox = Inbox::new(NotificationHistory::new(10));
    let image_call = || {
        notify_call_with(
            "mail",
            "with icon",
            0,
            [(
                "image-data",
                MessageItem::Struct(vec![
                    MessageItem::Int32(1),
                    MessageItem::Int32(1),
                    MessageItem::Int32(4),
                    MessageItem::Bool(true),
                    MessageItem::Int32(8),
                    MessageItem::Int32(4),
                    MessageItem::from(&[255_u8, 0, 0, 255][..]),
                ]),
            )],
        )
    };
    inbox.history.set_dnd(true);
    assert!(notify_id(inbox.call(&image_call())).is_some());
    assert!(!inbox.images.has_work());
    assert!(inbox.history.entries().next().unwrap().view.image.is_none());

    inbox.history.set_dnd(false);
    for index in 0..MAX_NOTIFICATIONS {
        assert!(notify_id(inbox.notify("mail", &index.to_string(), 1)).is_some());
    }
    assert!(notify_id(inbox.call(&image_call())).is_none());
    assert!(!inbox.images.has_work());
}

#[test]
fn sender_quota_does_not_block_other_connections_or_same_sender_replacements() {
    let mut inbox = Inbox::new(NotificationHistory::new(10));
    let send = |inbox: &mut Inbox, sender: &str, summary: &str, replaces_id| {
        let mut call = notify_call_with("mail", summary, replaces_id, []);
        call.set_sender(Some(dbus::strings::BusName::new(sender).unwrap()));
        notify_id(inbox.call(&call))
    };
    let first = send(&mut inbox, ":1.10", "first", 0).unwrap();
    for index in 1..MAX_NOTIFICATIONS_PER_SENDER {
        assert!(send(&mut inbox, ":1.10", &index.to_string(), 0).is_some());
    }
    assert!(send(&mut inbox, ":1.10", "over quota", 0).is_none());
    assert_eq!(send(&mut inbox, ":1.10", "first", 0), Some(first));
    let other = send(&mut inbox, ":1.11", "first", first).unwrap();
    assert_ne!(other, first);
    assert_eq!(send(&mut inbox, ":1.10", "replacement", first), Some(first));
    assert_eq!(inbox.notifications[&other].view.summary, "first");
}

#[test]
fn removing_by_sender_drops_only_that_client_in_id_order() {
    let mut inbox = Inbox::new(NotificationHistory::new(10));
    let first = notify_id(inbox.call(&sender_notify(":1.20", "first"))).unwrap();
    let other = notify_id(inbox.call(&sender_notify(":1.21", "other"))).unwrap();
    let third = notify_id(inbox.call(&sender_notify(":1.20", "third"))).unwrap();

    assert_eq!(
        remove_for_sender(&mut inbox.notifications, ":1.20"),
        vec![first, third]
    );
    assert_eq!(
        inbox.notifications.keys().copied().collect::<Vec<_>>(),
        vec![other]
    );
    // A name with no live toasts removes nothing.
    assert_eq!(
        remove_for_sender(&mut inbox.notifications, ":1.99"),
        Vec::<u32>::new()
    );
    assert_eq!(inbox.notifications.len(), 1);
}

#[test]
fn vanished_client_toasts_are_closed_and_reported() {
    let mut inbox = Inbox::new(NotificationHistory::new(10));
    let gone = notify_id(inbox.call(&sender_notify(":1.10", "first"))).unwrap();
    let kept = notify_id(inbox.call(&sender_notify(":1.11", "second"))).unwrap();

    let mut signal = Message::new_signal(DBUS_PATH, DBUS_INTERFACE, NAME_OWNER_CHANGED)
        .expect("owner changed signal");
    signal.set_sender(Some(
        dbus::strings::BusName::new(DBUS_SERVICE).expect("valid bus name"),
    ));
    signal.append_items(&[
        MessageItem::Str(":1.10".to_owned()),
        MessageItem::Str(":1.10".to_owned()),
        MessageItem::Str(String::new()),
    ]);
    let mut signals = Vec::new();
    let disposition = handle_message(
        &signal,
        &mut ProviderState::Owned,
        &mut inbox.notifications,
        &mut inbox.updates,
        &mut inbox.next_id,
        &mut inbox.history,
        &mut inbox.history_links,
        &mut inbox.images,
        &mut inbox.inhibitions,
        &mut signals,
        &mut false,
        Instant::now(),
    );

    assert!(matches!(disposition, MessageDisposition::Handled));
    assert_eq!(
        inbox.notifications.keys().copied().collect::<Vec<_>>(),
        vec![kept]
    );
    assert_eq!(
        inbox.updates.back(),
        Some(&NotificationUiUpdate::Close {
            id: gone,
            reason: NotificationCloseReason::Undefined,
        })
    );
    assert_eq!(signals.len(), 1);
    assert_eq!(
        signals[0].member().expect("member").to_string(),
        "NotificationClosed"
    );
    assert_eq!(
        signals[0].get_items(),
        vec![MessageItem::UInt32(gone), MessageItem::UInt32(4)]
    );
}

/// A `CloseNotification` call for `id` attributed to `sender`.
fn sender_close(id: u32, sender: &str) -> Message {
    let mut call = Message::new_method_call(
        NOTIFICATIONS_SERVICE,
        NOTIFICATIONS_PATH,
        NOTIFICATIONS_INTERFACE,
        "CloseNotification",
    )
    .expect("close call");
    call.set_serial(1);
    call.set_sender(Some(
        dbus::strings::BusName::new(sender).expect("valid sender name"),
    ));
    call.append_items(&[MessageItem::UInt32(id)]);
    call
}

#[test]
fn another_connection_closes_a_notification_by_id() {
    let mut inbox = Inbox::new(NotificationHistory::new(10));
    let kept = notify_id(inbox.call(&sender_notify(":1.30", "first"))).unwrap();
    let other = notify_id(inbox.call(&sender_notify(":1.31", "second"))).unwrap();

    let mut signals = Vec::new();
    let disposition = handle_message(
        &sender_close(other, ":1.30"),
        &mut ProviderState::Owned,
        &mut inbox.notifications,
        &mut inbox.updates,
        &mut inbox.next_id,
        &mut inbox.history,
        &mut inbox.history_links,
        &mut inbox.images,
        &mut inbox.inhibitions,
        &mut signals,
        &mut false,
        Instant::now(),
    );

    assert!(matches!(disposition, MessageDisposition::Reply(_)));
    assert_eq!(
        inbox.notifications.keys().copied().collect::<Vec<_>>(),
        vec![kept]
    );
    assert_eq!(
        inbox.updates.back(),
        Some(&NotificationUiUpdate::Close {
            id: other,
            reason: NotificationCloseReason::Closed,
        })
    );
    assert_eq!(signals.len(), 1);
    assert_eq!(
        signals[0].get_items(),
        vec![MessageItem::UInt32(other), MessageItem::UInt32(3)]
    );
}

#[test]
fn name_request_expires_at_its_reply_bound() {
    let now = Instant::now();
    let request = NameRequest {
        serial: 3,
        deadline: now + NAME_REQUEST_TIMEOUT,
    };
    assert!(!name_request_expired(request, now));
    assert!(name_request_expired(request, now + NAME_REQUEST_TIMEOUT));
    // A queued request is not an unavailable name, so an owner release does not retry it.
    assert!(!retries_name(ProviderState::Requesting, true));
}

#[test]
fn request_name_call_targets_the_bus_daemon() {
    let call = request_name_call().expect("request");
    assert_eq!(call.destination().as_deref(), Some(DBUS_SERVICE));
    assert!(call.member().is_some_and(|member| member == "RequestName"));
}

#[test]
fn name_request_settles_only_on_its_own_reply() {
    let mut request = request_name_call().expect("request");
    request.set_serial(7);
    let mut pending = Some(NameRequest {
        serial: 7,
        deadline: Instant::now(),
    });
    let mut state = ProviderState::Requesting;

    // A reply to another call is left for the general handler, and the request stays pending.
    let mut other = request_name_call().expect("request");
    other.set_serial(8);
    assert!(!settle_name_reply(
        &other.method_return().append1(1_u32),
        &mut pending,
        &mut state,
    ));
    assert!(pending.is_some());
    assert_eq!(state, ProviderState::Requesting);

    assert!(settle_name_reply(
        &request.method_return().append1(1_u32),
        &mut pending,
        &mut state,
    ));
    assert_eq!(state, ProviderState::Owned);
    assert!(pending.is_none());
}

#[test]
fn refused_or_failed_name_request_leaves_the_provider_unavailable() {
    let mut call = request_name_call().expect("request");
    call.set_serial(9);
    let request = NameRequest {
        serial: 9,
        deadline: Instant::now(),
    };

    // 2 is "queued": another connection owns the name.
    let mut pending = Some(request);
    let mut state = ProviderState::Requesting;
    assert!(settle_name_reply(
        &call.method_return().append1(2_u32),
        &mut pending,
        &mut state,
    ));
    assert_eq!(state, ProviderState::Unavailable);

    let failure = call.error(
        &ErrorName::new("org.freedesktop.DBus.Error.Failed").expect("error name"),
        &CString::new("refused").expect("error text"),
    );
    let mut pending = Some(request);
    let mut state = ProviderState::Requesting;
    assert!(settle_name_reply(&failure, &mut pending, &mut state));
    assert_eq!(state, ProviderState::Unavailable);
    assert!(pending.is_none());
}

/// A `Notify` from `:1.10` for `chat`, replacing `replaces_id`, with an urgency and an optional
/// progress `value` hint.
fn chat_update(replaces_id: u32, summary: &str, urgency: u8, progress: Option<i32>) -> Message {
    let mut hints = vec![
        ("urgency", MessageItem::Byte(urgency)),
        ("desktop-entry", MessageItem::Str("chat".to_owned())),
    ];
    if let Some(value) = progress {
        hints.push(("value", MessageItem::Int32(value)));
    }
    let mut call = notify_call_with("chat", summary, replaces_id, hints);
    call.set_sender(Some(
        dbus::strings::BusName::new(":1.10").expect("valid sender name"),
    ));
    call
}

#[test]
fn critical_replacement_never_expires_and_normal_replacement_does() {
    let mut inbox = Inbox::new(NotificationHistory::new(10));
    let id = notify_id(inbox.call(&chat_update(0, "one", 1, None))).unwrap();
    assert!(inbox.notifications[&id].expires_at.is_some());

    inbox.call(&chat_update(id, "alarm", 2, None));
    assert!(inbox.notifications[&id].expires_at.is_none());

    inbox.call(&chat_update(id, "again", 1, None));
    assert!(inbox.notifications[&id].expires_at.is_some());
}

#[test]
fn do_not_disturb_hides_a_normal_replacement_but_not_progress_or_critical() {
    let mut inbox = Inbox::new(NotificationHistory::new(10));
    let id = notify_id(inbox.call(&chat_update(0, "copy", 1, Some(10)))).unwrap();
    inbox.history.set_dnd(true);

    // A progress update passes Do Not Disturb and keeps its bar on screen.
    assert_eq!(
        notify_id(inbox.call(&chat_update(id, "copy 50%", 1, Some(50)))),
        Some(id)
    );
    assert_eq!(inbox.notifications[&id].view.summary, "copy 50%");

    // A normal update to the visible toast is hidden; its history entry still takes the new text.
    assert_eq!(
        notify_id(inbox.call(&chat_update(id, "done", 1, None))),
        Some(id)
    );
    assert!(inbox.notifications.is_empty());
    assert_eq!(inbox.history.len(), 1);
    assert_eq!(inbox.history.entries().next().unwrap().view.summary, "done");

    // A critical notification passes Do Not Disturb.
    let alarm = notify_id(inbox.call(&chat_update(0, "alarm", 2, None))).unwrap();
    assert!(inbox.notifications.contains_key(&alarm));
}

#[test]
fn hidden_replacement_updates_its_history_entry_in_place() {
    let mut inbox = Inbox::new(NotificationHistory::new(10));
    let id = notify_id(inbox.call(&chat_update(0, "one", 1, None))).unwrap();
    inbox.history.set_dnd(true);

    // The first hidden update removes the toast; the next finds its entry through the live link.
    assert_eq!(
        notify_id(inbox.call(&chat_update(id, "two", 1, None))),
        Some(id)
    );
    assert_eq!(
        notify_id(inbox.call(&chat_update(id, "three", 1, None))),
        Some(id)
    );
    assert!(inbox.notifications.is_empty());
    assert_eq!(
        inbox.history.len(),
        1,
        "the entry is updated, not duplicated"
    );
    assert_eq!(
        inbox.history.entries().next().unwrap().view.summary,
        "three"
    );
}

#[test]
fn replacing_a_dismissed_entry_keeps_its_id_with_or_without_do_not_disturb() {
    let mut inbox = Inbox::new(NotificationHistory::new(10));
    let id = notify_id(inbox.call(&chat_update(0, "one", 1, None))).unwrap();
    // The popup is dismissed: its history entry stays live, the toast does not.
    inbox.notifications.remove(&id);

    assert_eq!(
        notify_id(inbox.call(&chat_update(id, "two", 1, None))),
        Some(id)
    );
    assert_eq!(inbox.notifications[&id].view.summary, "two");
    assert_eq!(
        inbox.history.len(),
        1,
        "the entry is updated, not duplicated"
    );

    inbox.history.set_dnd(true);
    inbox.notifications.remove(&id);
    assert_eq!(
        notify_id(inbox.call(&chat_update(id, "three", 1, None))),
        Some(id)
    );
    assert!(inbox.notifications.is_empty());
    assert_eq!(inbox.history.len(), 1);
    assert_eq!(
        inbox.history.entries().next().unwrap().view.summary,
        "three"
    );
}

#[test]
fn auto_dnd_silences_normal_popups_like_the_user_switch() {
    let mut inbox = Inbox::new(NotificationHistory::new(10));
    inbox.history.set_auto_dnd(true);

    inbox.notify("chat", "quiet", 1);
    assert_eq!(inbox.notifications.len(), 0);
    assert_eq!(inbox.updates.len(), 0);
    assert_eq!(
        inbox.history.len(),
        1,
        "the suppressed popup is still recorded"
    );

    inbox.notify("chat", "alarm", 2);
    assert_eq!(inbox.notifications.len(), 1, "critical still shows");
    assert_eq!(inbox.history.len(), 2);
}

#[test]
fn auto_dnd_is_in_memory_and_leaves_the_user_switch_alone() {
    let mut history = NotificationHistory::new(10);
    let revision = history.revision();
    history.set_auto_dnd(true);
    assert!(history.auto_dnd());
    assert!(!history.dnd(), "the user's switch is untouched");
    assert_eq!(history.revision(), revision, "not a change to persist");
    history.set_auto_dnd(false);
    assert!(!history.auto_dnd());
    assert_eq!(history.revision(), revision);
}

/// An `Inhibit(application, reason, hints)` call from `sender`.
fn inhibit_call(sender: &str) -> Message {
    let mut call = Message::new_method_call(
        NOTIFICATIONS_SERVICE,
        NOTIFICATIONS_PATH,
        NOTIFICATIONS_INTERFACE,
        "Inhibit",
    )
    .expect("inhibit call");
    call.set_serial(1);
    call.set_sender(Some(
        dbus::strings::BusName::new(sender).expect("valid sender name"),
    ));
    let hints = MessageItem::from_dict(std::iter::once(Ok::<_, ()>((
        "desktop-entry".to_owned(),
        MessageItem::Str("game".to_owned()),
    ))))
    .expect("hints");
    call.append_items(&[
        MessageItem::Str("game".to_owned()),
        MessageItem::Str("playing".to_owned()),
        hints,
    ]);
    call
}

/// An `UnInhibit(cookie)` call from `sender`.
fn uninhibit_call(sender: &str, cookie: u32) -> Message {
    let mut call = Message::new_method_call(
        NOTIFICATIONS_SERVICE,
        NOTIFICATIONS_PATH,
        NOTIFICATIONS_INTERFACE,
        "UnInhibit",
    )
    .expect("uninhibit call");
    call.set_serial(1);
    call.set_sender(Some(
        dbus::strings::BusName::new(sender).expect("valid sender name"),
    ));
    call.append_items(&[MessageItem::UInt32(cookie)]);
    call
}

/// The cookie a successful `Inhibit` returned; `None` for an error reply.
fn cookie_of(disposition: MessageDisposition) -> Option<u32> {
    let MessageDisposition::Reply(reply) = disposition else {
        return None;
    };
    (reply.msg_type() == MessageType::MethodReturn).then(|| reply.read1::<u32>().expect("cookie"))
}

/// True for a successful reply that carries no arguments, such as `UnInhibit`'s.
fn is_method_return(disposition: &MessageDisposition) -> bool {
    matches!(
        disposition,
        MessageDisposition::Reply(reply) if reply.msg_type() == MessageType::MethodReturn
    )
}

#[test]
fn inhibit_is_released_by_its_owner_only() {
    let mut inbox = Inbox::new(NotificationHistory::new(10));
    let cookie = cookie_of(inbox.call(&inhibit_call(":1.40"))).expect("inhibit reply");
    assert_ne!(cookie, 0);
    assert!(!inbox.inhibitions.is_empty());

    assert!(
        !is_method_return(&inbox.call(&uninhibit_call(":1.41", cookie))),
        "another caller's release is an error"
    );
    assert!(!inbox.inhibitions.is_empty());

    assert!(is_method_return(
        &inbox.call(&uninhibit_call(":1.40", cookie))
    ));
    assert!(inbox.inhibitions.is_empty(), "the owner's release drops it");
}

#[test]
fn inhibit_is_dropped_when_its_owner_leaves_the_bus() {
    let mut inbox = Inbox::new(NotificationHistory::new(10));
    cookie_of(inbox.call(&inhibit_call(":1.40"))).expect("first");
    cookie_of(inbox.call(&inhibit_call(":1.40"))).expect("second");
    cookie_of(inbox.call(&inhibit_call(":1.41"))).expect("other");

    let mut signal = Message::new_signal(DBUS_PATH, DBUS_INTERFACE, NAME_OWNER_CHANGED)
        .expect("owner changed signal");
    signal.set_sender(Some(
        dbus::strings::BusName::new(DBUS_SERVICE).expect("valid bus name"),
    ));
    signal.append_items(&[
        MessageItem::Str(":1.40".to_owned()),
        MessageItem::Str(":1.40".to_owned()),
        MessageItem::Str(String::new()),
    ]);
    let mut signals = Vec::new();
    handle_message(
        &signal,
        &mut ProviderState::Owned,
        &mut inbox.notifications,
        &mut inbox.updates,
        &mut inbox.next_id,
        &mut inbox.history,
        &mut inbox.history_links,
        &mut inbox.images,
        &mut inbox.inhibitions,
        &mut signals,
        &mut false,
        Instant::now(),
    );

    assert!(
        !inbox.inhibitions.is_empty(),
        "the remaining client still holds its inhibition"
    );
    assert_eq!(inbox.inhibitions.release_owner(":1.41"), 1);
    assert!(inbox.inhibitions.is_empty());
}

#[test]
fn malformed_inhibit_is_refused() {
    let mut inbox = Inbox::new(NotificationHistory::new(10));
    let mut call = Message::new_method_call(
        NOTIFICATIONS_SERVICE,
        NOTIFICATIONS_PATH,
        NOTIFICATIONS_INTERFACE,
        "Inhibit",
    )
    .expect("call");
    call.set_serial(1);
    call.set_sender(Some(
        dbus::strings::BusName::new(":1.40").expect("valid sender name"),
    ));
    call.append_items(&[MessageItem::Str("game".to_owned())]);
    assert!(cookie_of(inbox.call(&call)).is_none());
    assert!(inbox.inhibitions.is_empty(), "a refused call holds nothing");
}
