# ARK AI: providers

The ARK AI window chats with two OpenAI-compatible providers. Both use one client,
`crates/flamewm-assistant-core/src/openai.rs`, which runs HTTP through `curl` and reads SSE.

## Providers

| Provider | Endpoint | Key | Detection |
|---|---|---|---|
| ARK AI (default) | `https://ai.arkflame.com/v1` | `assistant.apiKey` in Settings, or the public default key | Always listed. Models from `GET /models`, fallback `lite`, `flash`, `pro` |
| Hermes | `http://127.0.0.1:8645/v1` | Dummy bearer, the proxy ignores it | Probed off the UI thread when the window opens, each time the model menu opens, and at the start of each turn while Hermes is selected |

- The Hermes probe is `GET /health`, then `GET /v1/models`, each limited to 300 ms (`PROBE_LIMIT` in
  `crates/flamewm-assistant-core/src/hermes.rs`). It counts as a
  model proxy only when `status` is `ok`, `platform` is absent, `upstream` is set, and
  `authenticated` is not `false`. HTML, a non-JSON model list or an empty list means not running.
- The Hermes group appears in the model menu only while a probe succeeds. The window and each menu
  open start a probe on their own thread (`probe_proxy_in_background` in
  `crates/flamewm-assistant/src/host.rs`), so the window never waits for it: the group appears when
  the reply lands as `Msg::Proxy` and sets `proxy` in `flamewm-assistant/src/lib.rs`. One probe runs
  at a time; a menu open while one is in flight shows the result of that one. A turn's probe also
  sets `proxy`. When the list changes with the menu open, the menu pages back to the current
  selection.
- Test hooks: `FLAMEWM_ASSISTANT_ARK_BASE` and `FLAMEWM_ASSISTANT_PROXY_URL`. Each accepts only
  `http://127.0.0.1` or `http://localhost`. Other hosts are ignored.
- Only `https`, or `http` on 127.0.0.1 or localhost, is accepted, so a key never travels in cleartext.
- The bearer goes to curl on stdin (`-K -`) and never appears in argv or logs.

## Model menu and selection

- One menu lists ARK AI models, then Hermes models under its own header. The check mark marks the
  current provider and model. Search matches ids in every group and hides groups with no match.
- Paging runs over the flattened rows. Header rows count toward the page size.
- The choice is saved in `state.json` as `{"provider":"ark"|"hermes","model":...}`. A file without
  `provider` is a legacy ARK state and maps to ARK `flash`.

## Turns and fallback

- Each turn goes to the selected provider. A Hermes turn probes the proxy first. When the proxy is
  gone, the turn uses ARK `flash` and the notice says so.
- Footer: "Powered by ARK AI" with ARK selected, "Via Hermes proxy · model only" with Hermes.
- Errors are short and user-facing. Raw HTML or JSON bodies are never shown.

## Saving and refused writes

- A send's user message is appended on a writer thread (`submit` in `flamewm-assistant/src/lib.rs`),
  so the window thread does not fsync. The turn starts only after the writer reports the message
  saved (`Msg::Stored`).
- A reply the store refuses is kept as `unsaved` and shown as the streaming text, with the save
  error in the notice. The next send retries it on the writer thread before its own message
  (`Msg::Retried`). A saved retry joins the chat and the send goes on. A refused retry ends the send:
  the typed text stays in the input, the notice keeps the error, and the reply stays kept.
- Clearing the chat drops a kept reply. Closing the window joins the send's writer (`close` in
  `flamewm-assistant/src/lib.rs`), takes back a reply the writer refused, and tries the save once
  more before the process exits. The window is gone by then, so that fsync holds up nothing on
  screen. A second refusal is written to stderr.
- A refused append reopens the store from its folder before the error is reported, since the core
  requires a reopen after an error. If the reopen fails too, the append error is still the one shown.
- Model choices go to a saver thread (`spawn_session_saver`) that writes them in order. A burst of
  choices saves only the last one, and a refused save becomes a notice.
- Scrolling try-locks the store (`scroll_lines`). While a writer holds the lock through its fsync,
  the move stays within the messages already loaded (`NoLoad`), and the next wheel step loads more.
- Known gap: the window thread still locks the store to save a reply, to clear the chat and to read
  the request history. Each waits for a fsync that runs on the saver or writer thread at that moment.
- Known gap: a turn still running at close is cancelled and its streamed text is not saved, and a
  reply that arrived but was not yet read from the window's queue is not saved either. Close does
  not drain that queue.

## Verification

- Unit tests use fake ARK-like and proxy-like servers (`test_support::serve`). They cover the
  shared SSE path, bearer headers, probe rules, grouped menu rows and fallback.
- Live: one streamed `Hello` to `https://ai.arkflame.com/v1/chat/completions` with model `flash`
  returned HTTP 200, `text/event-stream`, 12 `data:` frames.
- Not verified here: the real Hermes proxy was not used by tests or screenshots. Screenshots on a
  scratch display are not yet taken.

## Taskbar button and popover

- `assistant.taskbarIcon` (default on) shows a white ARK AI button in the taskbar, next to the
  tray items. It shows only while `assistant.enabled` is also on. Settings > ARK AI >
  "Show assistant in taskbar" flips it.
- The button (`tray-assistant`, `ui/shell/panel.html`, icon `assets/web/breeze/ark-ai.svg`)
  sends `assistant.open`. The shell resolves the button rect and runs
  `flamewm-assistant --popover X Y WIDTH HEIGHT` with device pixels.
- Choice: the popover reuses the assistant binary, not the shell's in-process popup machinery. The
  shell's popups are rendered from build-time artifacts; hosting the chat there would duplicate the
  assistant UI. The popover is an override-redirect window (`UiWindowRole::PopupMenu`, `_NET_WM_WINDOW_TYPE_POPUP_MENU`),
  so the WM draws no frame or titlebar.
- Placement: centred on the button, above it for a button in the lower half of the root and below
  it otherwise, kept on the root (`popover::origin`).
- Dismissal: a root press outside the popover and the button, or Escape, exits it. A press on the
  button is left to the shell: its release launches `flamewm-assistant --popover` again, and
  `instance::claim` stops the open window, the same toggle as Super+C.
- Super+C and Settings > Open assistant still open the normal window.
- Limits: the popover does not take keyboard focus by itself, so Escape works only when the pointer
  is over it or the X focus is on it. Presses are compared in logical pixels, which match device
  pixels at the default scale only.
