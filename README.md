# Sizar — Experimental Desktop Email Client for Windows

**Experimental / Early Access.** Sizar (formerly RustMail) is a local Windows email client built with Rust, Tokio, Tauri 2, Svelte 5, SQLx and SQLite. IMAP/SMTP is the primary connection method; Google OAuth with Gmail REST API is an additional **Beta** integration. Sizar is not a backup: retain important mail on the provider's server and keep independent backups.

[Русская версия](README_RU.md)

## Current capabilities

- Multiple IMAP accounts, folders, incremental/background sync, IDLE where supported, local search, read status and basic message actions.
- SMTP sending with To/CC/BCC, text/HTML MIME and attachments; IMAP APPEND can save a copy in Sent.
- Local drafts with optional IMAP Drafts sync, attachments, replies and forwarding.
- Windows Credential Manager for secrets; SQLite and blob files for local mail.
- Gmail OAuth Beta: REST labels/categories, full and history sync, read status, sending, server drafts and selected message actions. Automated tests exist, but wider real-account verification is still needed.

Draft attachments are stored locally and are not included in the server-side IMAP Drafts copy. They will not be available in another mail client.

**Mail.ru via IMAP/SMTP is the most thoroughly tested live path.** A separate test account confirmed IMAP connection and sync, SMTP TLS/authentication, one delivered message with one Sent copy, and an HTML `multipart/alternative` message. This does not prove every account or setting works. A server draft left after a confirmed send is still under investigation.

## Connect a mailbox

Open **Accounts**, add an account and enter your provider's IMAP/SMTP settings and appropriate **app password**. A normal mailbox password does not work with every provider; SMTP may need separate settings.

For Mail.ru, create a [password for an external application](https://help.mail.ru/mail/faq/password/external/) under Mail settings → Security → Passwords for external applications. Check that [IMAP/POP/SMTP access is enabled](https://help.mail.ru/mail/security/protection/settings/). Some accounts may require phone linking or confirmation for registration, access or client setup. If blocked, contact [official Mail.ru support](https://help.mail.ru/). In the developer's experience support has sometimes replied outside usual working hours; no response time is guaranteed.

For Gmail over IMAP/SMTP, Google [app passwords](https://support.google.com/accounts/answer/185833) require two-step verification and are unavailable for some accounts, including some organization and Advanced Protection accounts. Use Google's official settings; do not disable account protection.

## Google OAuth Beta: three options

1. **Shared developer OAuth (current testing).** Contact **@xmasscream** on Telegram. Send **only the Google account address for testing**. The developer adds it to the project's OAuth **Test users**; then connect via **Add Google** in a Sizar build configured with those credentials. **Never send passwords, Client Secrets or OAuth tokens.** This is not an unrestricted public sign-in service.
2. **Bring your own OAuth credentials.** Build the application yourself with your own Google Cloud configuration. Steps are below.
3. **Future public OAuth.** The developer will need to move the appropriate External app to Production, complete applicable Google verification for Gmail scopes and meet Gmail-data requirements. Connection without manual Test-user enrollment under an approved configuration is **not available yet**.

An ordinary user of a **properly configured shared build** need not create a Cloud project or OAuth credentials. An unconfigured source or CI build cannot provide shared Google sign-in.

To build with your own Google OAuth configuration:

1. Create a Google Cloud project.
2. Enable the Gmail API for that project.
3. Configure Google Auth Platform / the OAuth consent screen.
4. Choose an **External** audience when using a personal account outside an organization.
5. Create an OAuth Client ID of type **Desktop app**.
6. Add your test Google account to **Test users** while the External app is in Testing.
7. Obtain the Client ID and Client Secret for that Desktop client.
8. Set `RUSTMAIL_GOOGLE_CLIENT_ID` and `RUSTMAIL_GOOGLE_CLIENT_SECRET` in the *build environment*. Do not put their values in Git or CI logs.
9. Build Sizar with `npm run tauri build`. The code uses `option_env!`; changing these values requires recompilation.

Under Google's [External Testing rules](https://support.google.com/cloud/answer/15549945), up to 100 test users may be listed. For Gmail scopes, test-user authorization expires after seven days; an offline refresh token issued in Testing expires too. Access-token lifetime is separate. Remaining on the Test users list does not renew consent: users may need to authorize again. The developer does **not** need to rotate the Client ID/Secret or rebuild just because seven days passed. Google's newer **Personal** audience has different rules but is limited to the project creator, so it is not this shared testing path.

The code implements Desktop authorization-code flow with PKCE S256, state checking, a `127.0.0.1` loopback callback, OIDC identity checks and refresh-token storage in Windows Credential Manager. Reading uses `gmail.readonly`; separate consent can establish `gmail.modify` for writes. Google classifies both as [restricted Gmail scopes](https://developers.google.com/workspace/gmail/api/auth/scopes). A desktop app is a **public client**: a Client Secret embedded in a binary cannot stay confidential. Public use may require verification and, depending on Google's assessment of data handling, an independent security assessment. See [Google's Desktop OAuth guide](https://developers.google.com/identity/protocols/oauth2/native-app).

## Limitations and plans

- Google OAuth remains Beta/Testing; sign-in depends on developer configuration and Google limits. Gmail sync, sending, drafts and attachments need broader live testing.
- An IMAP server draft can remain after sending if its UID is unavailable or deletion fails. Inspect Drafts before resending; never blindly retry an uncertain SMTP delivery.
- Rich-text formatting is still being validated. Test important formatting and attachments before relying on them.
- Windows 10 has been tested. Windows 11 is a target but has not received equivalent real-world validation.
- Planned: Gmail sync reliability, public OAuth verification, editor and UI improvements, and more provider testing.

## Build and install

Use Windows with Rust/Cargo, Node.js/npm, Microsoft C++ Build Tools, Windows SDK and WebView2 Runtime. From the repository root:

```powershell
npm install
npm run tauri dev
npm run tauri build
```

The NSIS installer is created at `target/release/bundle/nsis/Sizar_0.1.0_x64-setup.exe`; the application executable is in `target/release/`. CI builds without Google OAuth credentials and must not be presented as a configured Google release. Install with NSIS; local app data must never be committed to Git.

## Development checks

```powershell
cargo test --workspace --offline
cargo clippy --workspace --all-targets --offline -- -D warnings
cargo fmt --all -- --check
node --test --test-isolation=none
npm run check
npm run build
npm run tauri build
git diff --check
```

Core logic lives in `crates/rustmail-core`, Tauri commands and platform adapters in `crates/rustmail-app`, and Svelte UI in `src`. See [OAuth architecture](docs/oauth-architecture.md). License: [MIT](LICENSE).
