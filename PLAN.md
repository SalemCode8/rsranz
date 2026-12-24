# Switchboard Native — Feature Parity & Roadmap Plan

Clean-room, open-source multi-service desktop workspace shell written in pure **Rust + GTK3 + WebKitGTK 4.1** (no Electron, no Chromium, no JS UI shell, no proprietary Franz code, branding, cloud backend, or subscription paywalls).

- **Project:** `switchboard-native/`
- **Binary (debug):** `switchboard-native/target/debug/switchboard-native`
- **Data dir:** `$XDG_DATA_HOME/switchboard-native/` (`state.json` + `sessions/<service-id>/`)

## Architecture & Quality Principles

- **Pure native shell:** GTK3 + Cairo vector icons + WebKitGTK 4.1 isolated per-service webviews.
- **No artificial caps:** Unlimited services and unlimited workspaces.
- **Local-first & clean-room:** All state stays on disk unless the user explicitly enables an external integration (BYOK AI, CalDAV, self-hosted sync, etc.).
- **Strict Rust hygiene:** Zero `.unwrap()` / `.expect()` in production code, `thiserror` domain errors, atomic temp+rename persistence, backward-compatible `serde(default)` migrations.
- **Per-slice verification gate:**
  1. GTK3 CSS validation via `Gtk.CssProvider` `parsing-error` hook (`CSS OK`)
  2. `cargo test --offline`
  3. `cargo clippy --offline --all-targets -- -D warnings`
  4. `cargo build --offline`
  5. Live launch and log inspection (zero CSS or WebKit errors)

---

## Completed (v0.1 Foundation)

- [x] **Unlimited services & isolated sessions** — Per-service `WebsiteDataManager`, `WebContext`, and favicon database under `$XDG_DATA_HOME/switchboard-native/sessions/<id>/`; starter catalog + custom URLs (`http`/`https` validated, bare hosts/localhost auto-prefixed with `https://`); live favicons with colored monogram fallback; edit, mute, move up/down, move across workspaces, and delete.
- [x] **Workspaces with custom colors & icons** — Create, edit, switch, and delete workspaces (guards last workspace and migrates orphaned services); 10 curated Cairo vector icons (`home`, `briefcase`, `code`, `chat`, `mail`, `globe`, `star`, `bolt`, `layers`, `user`) with a 5×2 picker grid, tinted badges in popover and Magic Bar, and backward-compatible default (`home`).
- [x] **Split view** — Native `gtk::Paned` horizontal split between two services in the active workspace, persisted ratio clamped to `[0.2, 0.8]`, swap action, and automatic cleanup on delete/pop-out/hibernate/workspace switch.
- [x] **Pop-out windows** — Live `WebView` reparenting into standalone windows with zero reload, safe detach on window close (`delete-event`), clear closed pop-out references so re-popping always works, and in-stage tether card (`Focus window` / `Bring back`).
- [x] **Service hibernation** — Unload idle `WebView` instances to free memory, wake on demand or on click, and `Hibernate inactive` bulk action in Magic Bar.
- [x] **Unread badges** — `<title>` unread count parsing for direct count pills (`99+` cap) and indirect indicator dots.
- [x] **Floating Magic Bar (`Ctrl+K`)** — Undecorated modal palette with `>` (actions), `@` (services), `#` (workspaces) prefixes, fuzzy ranking, recency ordering, favicons, workspace icon badges, contextual split/swap/hibernate-inactive/theme actions, quick-add valid URLs, `Down`/`Up` focus preservation, and `Ctrl+K`/`Esc` dismissal.
- [x] **High-contrast Light & Dark themes** — Cool steel-slate Light theme (distinct rail/header/canvas/card separation) and full `.theme-dark` override across main window, popovers, dialogs, and Magic Bar; persisted `ThemeMode` toggle in left rail and Magic Bar; native GTK popup preference sync (`set_gtk_application_prefer_dark_theme`).
- [x] **Custom Cairo vector icon set** — Zero-dependency `24×24` rounded-stroke icons inheriting live GTK CSS colors across Light, Dark, hover, active, and disabled states; active service favicon in header strip; color dots on quick-catalog presets.
- [x] **X11 / WebKitGTK stability** — `WEBKIT_DISABLE_DMABUF_RENDERER=1` default eliminating GBM buffer errors; fixed `overlay.set_hexpand(true)` rail stretching; atomic `state.json` save/load with corrupt-JSON fallback; `window.present()` and Enter-to-submit dialogs.
- [x] **Global shortcuts** — `Ctrl+K` (Magic Bar), `Ctrl+N` (Add service), `Ctrl+\` (Toggle split), `Ctrl+Shift+O` (Pop out/bring back), `Ctrl+R` (Reload), `Ctrl+1..9` (Switch service), intercepted even when a webview has focus.
- [x] **Unit test baseline** — 27 passing tests covering URL validation, badge parsing, workspace/service state invariants, Magic Bar ranking, hex color parsing, workspace icon normalization, theme persistence, and atomic storage.

---

## Phase 1: Core Shell Polish, Notifications & Sidebar Organization

- [ ] **Drag-and-drop rail reordering** — Reorder services directly via drag-and-drop on the left rail and drop services onto workspace entries to move them across workspaces.
- [ ] **Visual rail separators** — Insert, label, reorder, and delete divider lines between service groups in the left rail.
- [ ] **Sidebar layout controls** — Toggle sidebar placement (`left` / `right`), collapse/expand rail (`Ctrl+B`), and switch between compact and regular tile density (all persisted).
- [ ] **Per-service power settings** — Enable/disable toggle (unloads without deleting), per-service notifications toggle, direct/indirect badge toggle, persisted zoom level (`Ctrl+` / `Ctrl-` / `Ctrl+0`), custom User-Agent string, and optional per-service custom CSS/JS injection (`UserContentManager`).
- [ ] **Expanded catalog & custom icons** — Expand starter presets with self-hosted templates (e.g., Element, Mattermost, Zulip, Nextcloud, Roundcube, Rocket.Chat) and allow uploading a custom local PNG/SVG icon per service.
- [ ] **Global Mute All & Do Not Disturb (DND)** — One-click rail button and Magic Bar action to silence audio and suppress desktop notifications across all services (persisted, with optional timed DND pause).
- [ ] **Unread preview popover** — Hover/right-click popover listing unread services across all workspaces with quick jump buttons.
- [ ] **Desktop notifications bridge** — Connect WebKitGTK `connect_show_notification` to Linux `org.freedesktop.Notifications` (via D-Bus), respecting DND and per-service mute/notification toggles, with click-to-focus the originating service.
- [ ] **Workspace cleanup** — Remove the superseded `../switchboard-shell/` Electron prototype once confirmed unneeded.

---

## Phase 2: Linux Desktop Integration, System Tray & Packaging

- [ ] **System tray icon** — Native `StatusNotifierItem` / AppIndicator tray entry showing total unread count/dot with menu (`Show/Hide`, `Mute All / DND`, `Switch Workspace`, `Quit`).
- [ ] **Window lifecycle settings** — Close-to-tray vs. Quit, minimize-to-tray, start minimized to tray, and launch at login (`~/.config/autostart/switchboard-native.desktop`).
- [ ] **Window geometry persistence** — Save and restore window width, height, and maximized state across launches.
- [ ] **Release build & desktop install** — `cargo build --release`, install binary to `~/.local/bin/switchboard`, ship hicolor SVG/PNG app icons, install `~/.local/share/applications/switchboard-native.desktop`, and register `switchboard://` URI scheme (service switch / quick add).
- [ ] **Diagnostics & storage panel** — Display app/GTK/WebKitGTK versions, per-service disk usage (data + cache), one-click cache clear, and sanitized log/diagnostic bundle export.

---

## Phase 3: Built-in Browser Tabs, Find-in-Page, Media & Downloads

- [ ] **Find-in-page bar (`Ctrl+F`)** — Inline bar wired to WebKitGTK `FindController` with match counter, next/previous navigation, case-sensitivity toggle, and `Esc` dismiss.
- [ ] **In-app browser tabs** — Full browser tab type with Back/Forward/Stop/Reload/URL bar, selectable search engine (DuckDuckGo, Google, Kagi, Brave Search, Startpage, Ecosia, Bing), and configurable link-opening policy (`system browser`, `in-app browser tab`, or floating **Peek** preview).
- [ ] **Downloads manager** — Hook `WebContext::connect_download_started` into a Downloads drawer showing progress bars, cancel/retry, open file, reveal in file manager, and persisted history.
- [ ] **Built-in file & PDF preview viewer** — In-app preview modal for downloaded images, plain text/code, and PDFs (via WebKitGTK or `poppler-glib`).
- [ ] **Permissions, audio indicator & PiP** — Handle `connect_permission_request` with a per-service privacy prompt/overlay (camera, microphone, screen share, geolocation, notifications, clipboard), live speaker indicator on rail tiles playing audio, and floating mini-window / Auto-PiP helper for calls.

---

## Phase 4: Productivity Suite (Collapsible Right Utility Rail)

- [ ] **Todos panel** — Multiple lists, drag reordering, due dates with desktop reminders, show/hide completed toggle, source links back to originating services/URLs, and Magic Bar search/create indexing.
- [ ] **Snippets & slash insertion** — Reusable text templates with `{{date}}`, `{{clipboard}}`, and custom placeholders; trigger via Magic Bar or inline slash command to insert into the active WebView.
- [ ] **Unified Calendar panel** — CalDAV support plus optional Google Calendar (API v3) and Microsoft Graph OAuth; working hours, event notes, meeting notification reminders, calendar visibility toggles, `.ics` import/export, and Magic Bar indexing.
- [ ] **Universal Translation** — Translate selected text from context menu, Magic Bar, or utility drawer via user-configured LibreTranslate, DeepL, or BYOK LLM endpoint (with cancel support).

---

## Phase 5: Privacy, Security & Network Controls

- [ ] **Privacy Shield (content blocker)** — Built-in ad and tracker blocking via WebKitGTK `UserContentFilterStore` (EasyList/EasyPrivacy compiled rules), manual/scheduled rule updates, and per-service exclusions.
- [ ] **App & per-workspace lock** — Argon2id-hashed PIN/passphrase lock, lock-on-startup, idle auto-lock timeout, per-workspace lock toggle, and optional PAM / `fprintd` biometric unlock.
- [ ] **Per-service proxy & TLS controls** — HTTP/HTTPS/SOCKS5 proxy configuration via `WebsiteDataManager::set_network_proxy_settings` with credentials stored in Linux Secret Service keyring, plus per-host custom TLS certificate trust/revocation (`allow_tls_certificate_for_host`) on certificate error pages.
- [ ] **Password manager autofill bridge** — Optional opt-in integration with 1Password CLI (`op`), KeePassXC (`keepassxc-proxy`), Bitwarden CLI, or Linux Secret Service with login-form detection, explicit user confirmation picker, and custom service mappings.

---

## Phase 6: Local SQLite Store & Personal Productivity Analytics

- [ ] **Local SQLite backend (`rusqlite`)** — Structured storage for todos, snippets, downloads, notification history, full-text search index (FTS5), and attention metrics, with seamless one-time import/sync alongside `state.json`.
- [ ] **Local Productivity Analytics panel** — Native Cairo charts showing:
  - Foreground attention time, visits, active days, and attention share per service and workspace.
  - Todo creation/completion and linked-task completion rates.
  - Magic Bar usage, query success rate, and selection latency.
  - Export to JSON/CSV (strictly local, zero telemetry by default).

---

## Phase 7: Local AI Assistant, Magic Bar "Ask" Mode, MCP & Voice (Optional / BYOK)

- [ ] **BYOK & local model providers** — Support OpenAI, Anthropic, Google Gemini, OpenRouter, Mistral, custom OpenAI-compatible endpoints, Ollama (auto-discovery + custom URL), and LM Studio; store API keys in Linux Secret Service; track daily/monthly token usage; add per-feature toggles and a local **AI Activity Log**.
- [ ] **Streaming AI Assistant & Magic Bar "Ask" mode** — Collapsible multi-thread assistant drawer with history, regeneration, saved `/skill` prompt shortcuts, Smart Snippets (`{{...}}` AI fill), opt-in active-page text extraction, and tool calls over local Todos, Snippets, Calendar, and Services.
- [ ] **Local loopback MCP server (`127.0.0.1`)** — Expose scoped tools (`read`, `draft`, `act`, `ui`) over local HTTP/OAuth with interactive approval prompts, "Never share" service/item exclusions, rate limits, audit log, and one-click undo.
- [ ] **External MCP client** — Connect the assistant to user-configured remote HTTPS MCP servers with OAuth and per-tool-call human-in-the-loop approval.
- [ ] **On-device voice dictation & voice-note transcription (optional)** — PipeWire audio capture + local Whisper / Parakeet ONNX engine, floating hold-to-dictate pill, dictation recall in Magic Bar, and optional AI post-editing.

---

## Phase 8: Native Messaging Clients, Self-Hosted Sync & Localization (Long-Term)

- [ ] **Native Email client** — Multi-account IMAP/SMTP/JMAP + Gmail/Microsoft Graph OAuth; unified/per-account inbox, drafts/outbox, aliases, signatures, snooze, color labels, remote-image privacy allowlist, `.eml` save/raw view, `mailto:` registration, and SQLite FTS5 search.
- [ ] **Optional native Signal client** — Connect to a user-installed `signal-cli` JSON-RPC daemon (no bundled JRE required by default) for E2EE chats, linked devices, groups, reactions, and attachments.
- [ ] **User-owned encrypted sync** — Optional end-to-end encrypted state/settings/todos/snippets sync over WebDAV, S3-compatible storage, or encrypted Git/file export (no proprietary cloud).
- [ ] **System theme auto-follow & localization** — Follow desktop dark/light preference via `org.freedesktop.portal.Settings` (`color-scheme`) in addition to manual Light/Dark, customizable accent colors, and UI localization via `fluent-rs` (including RTL layout mirroring).

---

## Out of Scope (Clean-Room & Linux Boundaries)

- Proprietary Franz Cloud AI, Franz accounts/billing, referral/trial/paywall tiers, waiting screens, or App Store/Windows Store purchase flows.
- Closed-source / proprietary Franz bundles, branding, icons, `wppconnect-wa.js` injection, or seasonal Franz assets.
- macOS-only native integrations (`iMessage` Full Disk Access / Apple Shortcuts, `EventKit`, `Apple SpeechAnalyzer`).
- Meta WhatsApp Business coexistence cloud flow (users can add WhatsApp Web directly as an isolated service).
- Mandatory telemetry or remote crash reporting.

---

## Recommended Execution Order

1. **Phase 2 (Desktop, Tray & Release Install)** — Makes Switchboard Native a true daily-driver Linux app (tray badge, close-to-tray, window geometry, release build, `.desktop` launcher).
2. **Phase 1 (Core Shell Polish & Desktop Notifications)** — Drag reordering, rail separators/collapse, DND/Mute All, zoom/enable toggles, and Linux D-Bus notifications.
3. **Phase 3 (Find-in-Page, Downloads & Permissions)** — `Ctrl+F`, download manager, camera/mic permission overlay, and audio indicator.
4. **Phase 4 (Todos & Snippets)** — Adds the right utility rail with immediate daily productivity value.
5. **Phase 5 → Phase 6 → Phase 7 → Phase 8** — Privacy/security hardening, SQLite + analytics, optional BYOK AI/MCP/voice, and long-term native clients/sync/i18n.
