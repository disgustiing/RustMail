# RustMail — Архитектура (фактическое состояние)

Версия документа: 0.41 · Дата: 21.12.2026

Документ переписан по результатам аудита исходного кода на коммите `e2cbfb5`
(`UI: improve account settings layout and scrolling`); в 0.36 отражена
фактическая реализация OAuth Infrastructure (Google Desktop Public Client) в
рабочем дереве поверх `e2cbfb5`, в 0.37 — минимальный путь запуска Google OAuth
из UI через IPC, в 0.38 — `prompt=select_account consent` и несколько
Google-аккаунтов, в 0.39 — UI-переключатель активного почтового аккаунта
(коммит не создан). В 0.39: `activeAccountId` в `App.svelte` больше не
привязан к первому аккаунту списка — его меняет выпадающее меню в шапке
левой панели (все подключённые аккаунты, для любого типа авторизации;
выбор живёт только в памяти и не сохраняется в SQLite). При смене аккаунта
`resetAccountContext` очищает папку, список, выбранное письмо, рассылку,
черновики, итоги массовых действий и статус синхронизации, а номера
запросов и проверка `accountId` отбрасывают запоздавшие ответы прежнего
аккаунта. Если активный аккаунт удалён, `reloadAccounts` выбирает первый
оставшийся или пустое состояние. Выбор отправителя «От кого» в редакторе
письма с активным аккаунтом не связан. В 0.40 к OAuth-командам была добавлена
`delete_google_oauth_client_id`, а отказ обмена кода возвращается как
`CoreError::OAuth(ExchangeRejected | UnavailableRejected)` с безопасной
диагностикой (HTTP status, код и описание ошибки Google, категория) при прежнем
IPC-коде `oauth_exchange_failed`. В 0.41 credentials Google OAuth перенесены из
пользовательской настройки в compile-time конфигурацию разработчика:
`RUSTMAIL_GOOGLE_CLIENT_ID` и `RUSTMAIL_GOOGLE_CLIENT_SECRET` (`option_env!` в
`services/oauth/provider.rs`), при отсутствии или некорректности любого из них —
`oauth_not_configured` до открытия браузера. Команды
`set_google_oauth_client_id` и `delete_google_oauth_client_id` и поле Client ID
в UI удалены; `get_google_oauth_config` возвращает только `{ configured }`.
Старый ключ `oauth.google.client_id` в SQLite не читается и не удаляется.
Общая архитектура
и модель состояния не менялись. Источник истины — код,
`Cargo.toml`/`Cargo.lock`, `package.json`, миграции SQLite, `tauri.conf.json` и
регистрация IPC-команд. Если утверждение ниже касается нереализованного
компонента, это указано явно.

Версия приложения в `Cargo.toml`, `tauri.conf.json` и `package.json` — `0.1.0`.
Номера вроде 0.47 (PROJECT_STATE) и 0.26 (этот документ) — версии внутренней
документации/этапов, а не версия приложения.

## 1. Назначение и границы

RustMail — локальный desktop-клиент почты для Windows 10/11 x64. Приложение не
имеет собственного сервера и подключается к почтовым серверам напрямую.
Рабочий сценарий подключения — IMAP/SMTP с логином и паролем. Реализована
OAuth 2.0 Infrastructure для Gmail Desktop Public Client (Authorization Code +
PKCE S256, loopback callback, хранение и ротация refresh token) на уровне
`rustmail-core`; Gmail REST Sync, `XOAUTH2` и Outlook/Microsoft 365 не
реализованы (см. §6 и §11).

Границы:

- `crates/rustmail-core` — ядро без зависимости от Tauri: доменная модель,
  порты, адаптеры (IMAP, SMTP, HTTPS, секреты, SQLite, MIME, файлы),
  сервисы (аккаунты, синхронизация, отправка, черновики, вложения, отписка,
  обслуживание хранилища, настройки).
- `crates/rustmail-app` — Tauri-оболочка: регистрация IPC-команд, состояние
  приложения, фоновые циклы, уведомления, нативные диалоги и открытие ссылок.
- `src/` — Svelte 5 + TypeScript интерфейс (Vite 8), общается с backend только
  через Tauri IPC (`invoke`) и событие `account-synced`.

## 2. Стек и фактические зависимости

Backend (Rust 1.85, edition 2021, `Cargo.lock`):

| Компонент | Что используется фактически |
|---|---|
| Runtime / UI | `tokio` 1.54.2, `tauri` 2.13.1 |
| БД | `sqlx` 0.9.1 (SQLite, встроенные миграции `sqlx::migrate!`) |
| Сериализация | `serde`, `serde_json`, `chrono` 0.4.46 |
| Ошибки | `thiserror` 2.0.21 |
| SMTP | `lettre` 0.11.26 (implicit TLS / STARTTLS, AUTH PLAIN/LOGIN) |
| IMAP | собственный клиент в `adapters/imap/` |
| TLS | `rustls` 0.23.46 + `webpki-roots` 1.0.10 |
| HTTPS | собственный HTTP/1.1 в `adapters/https.rs` и `services/images.rs` |
| OAuth | `oauth2` 5.0.0 (`default-features = false`, без встроенного HTTP-бэкенда) |
| MIME | `mail-parser` (разбор), `lettre` (сборка исходящих) |
| HTML | `ammonia` |
| Ссылки/URL | `url` |
| Windows | `windows-sys` (Credential Manager, MessageBoxW/ShellExecuteW, GetOpenFileNameW), `windows` 0.62.2 (WinRT Toast) |
| Логи | `tracing` / `tracing-subscriber`, вывод в stderr |
| Прочее | `bitflags`, `async-trait` |

Прямых зависимостей `async-imap`, `reqwest`, `keyring` в проекте нет, исходный
код их не использует. `reqwest` 0.13.5 присутствует в `Cargo.lock` только
транзитивно через `tauri` 2.13.1 (см. ADR 0002). Для OAuth принят ADR 0003:
`oauth2` 5.0.0 подключена как прямая зависимость `rustmail-core`
(`version = "=5.0.0"`, `default-features = false`, без `reqwest`) и
используется сервисами `services/oauth/` для Authorization Code + PKCE S256,
сборки authorization URL и разбора ответов token endpoint; транспорт — трейт
`AsyncHttpClient` поверх собственного HTTPS-адаптера. Обоснование собственных
адаптеров — `docs/adr/0002-own-network-and-secret-adapters.md`.

Frontend: Svelte 5.61.0, TypeScript 6.0.3, Vite 8.4.2, `@tauri-apps/api` 2.13.0,
`@tauri-apps/cli` 2.13.1, `svelte-check` 4.8.0. Других runtime-зависимостей нет.

## 3. Структура каталогов (фактическая)

```
crates/rustmail-core/src/
  db.rs                     # пул SQLite (WAL, FK, busy timeout 5 с), миграции
  domain/                   # account, mailbox, message, draft, ...
  ports/                    # traits: imap, mail, secrets, ...
  adapters/
    imap/proto.rs           # собственный IMAP4rev1-протокол (TLS, LOGIN, LIST, SELECT, FETCH, STORE, MOVE, APPEND, IDLE)
    imap/mod.rs             # ImapClient: TCP/TLS, таймауты, преобразование в доменные типы
    smtp.rs                 # отправка через lettre, сборка MIME
    https.rs                # минимальный HTTPS-клиент (One-Click отписки, form-POST для OAuth token endpoint)
    secrets.rs              # Windows Credential Manager + in-memory для тестов
    mime.rs                 # разбор MIME и санитизация HTML (ammonia)
    newsletter.rs           # разбор List-* заголовков
    files/                  # BlobStore для вложений и сырых писем
    sqlite/                 # репозитории + migrations/0001..0014
  services/                 # accounts, sync, background_sync, idle_watcher,
                            # sync_coordinator, mail_send, drafts, draft_attachments,
                            # unsubscribe, newsletter, images, notifications,
                            # maintenance, settings,
                            # oauth/ (google, callback, http_client, token_manager,
                            # flow, provider)
crates/rustmail-app/src/
  lib.rs                    # tauri::Builder и generate_handler! (49 команд)
  oauth.rs                  # GoogleLoginController: одна активная попытка входа, отмена по attempt_id, безопасное событие
  setup.rs                  # каталог данных, БД, BlobStore, фоновые циклы,
                            # повтор очереди удаления OAuth-секретов при старте
  notifications.rs          # Windows Toast (WinRT) и регистрация AUMID
  commands/                 # IPC-команды (accounts, messages, drafts, mail_send,
                            # newsletter, settings, save_dialog, link, app,
                            # demo, spike); html.rs формирует HTML-документ
                            # для iframe и IPC-команд не содержит
src/                        # Svelte 5 UI, src/lib/api.ts — обёртка invoke
tests/                      # Node-тесты (`node --test`)
crates/rustmail-core/tests/ # интеграционные Rust-тесты
```

## 4. Локальное хранилище (SQLite и файлы)

- Каталог данных — `app.path().app_data_dir()` (Tauri). В нём `rustmail.db` и
  каталог блобов (`BlobStore`). Логи пишутся в stderr.
- Подключение: WAL, `synchronous=NORMAL`, `foreign_keys=ON`, `busy_timeout=5 с`,
  пул до 4 соединений (`db.rs`).
- Миграции встроены в бинарник (`sqlx::migrate!`) и применяются при старте до
  показа окна.
- Файлы миграций: `0001_init.sql`, `0002_mailbox_role_all.sql`,
  `0003_attachment_blob.sql`, `0004_mailbox_cursor.sql`, `0005_trash_origin.sql`,
  `0006_attachment_filter.sql`, `0007_smtp_settings.sql`, `0008_drafts.sql`,
  `0009_draft_attachments.sql`, `0010_draft_reply.sql`, `0011_newsletters.sql`,
  `0012_blob_gc.sql`, `0013_oauth_accounts.sql`,
  `0014_oauth_secret_deletions.sql`
  (`crates/rustmail-core/src/adapters/sqlite/migrations/`).
  `0012_blob_gc.sql` создаёт очередь удаления блобов `blob_deletions`
  (`sha256` PK, `quarantine_name`, `kind` = `orphan`/`unknown`, `state` =
  `pending`/`quarantined`/`deleted`, `created_at`, `updated_at`), индексы по
  `state`, `quarantine_name` и `draft_attachments.blob_sha256`, а также
  BEFORE INSERT/UPDATE триггеры на `messages`, `attachments`, `outbox` и
  `draft_attachments`, запрещающие вставку/обновление ссылки на sha, пока он
  находится в `blob_deletions` (`RAISE(ABORT, 'blob deletion in progress')`).
  `0013_oauth_accounts.sql` добавляет в `accounts` колонки `oauth_provider`
  (`NULL` или `google`), `oauth_subject`, `oauth_secret_ref`,
  `oauth_secret_version` (≥ 1) и `oauth_status` (`active`/`reauth_required`)
  с уникальным индексом `(oauth_provider, oauth_subject)`; сам токен в SQLite
  не хранится. `0014_oauth_secret_deletions.sql` создаёт очередь
  `oauth_secret_deletions (secret_ref PK, account_id, created_at)` для
  отложенного удаления OAuth-секретов из SecretStore — в ней только имя ключа,
  не токен.
- Ключевые таблицы `0001_init.sql`: `accounts`, `mailboxes`, `messages`,
  `message_labels`, `attachments`, `blobs`, `outbox`, `settings`, FTS5-таблица и
  триггеры, индексы. Ограничения: `accounts.kind IN ('gmail','imap')`,
  `accounts.auth_kind IN ('oauth2','password')`; для Gmail предусмотрены колонки
  `gmail_history_id`, `gmail_history_synced_at`, `gmail_full_sync_at`. Колонки
  `gmail_*` — резерв схемы, а не реализованная интеграция; OAuth-колонки
  `0013` и очередь `0014` используются `services/oauth/` и
  `AccountService` (см. §6, §11).
- `outbox` создана схемой и учитывается при сборке мусора блобов
  (`services/maintenance.rs`), но отдельного фонового обработчика очереди
  отправки нет: отправка выполняется синхронно в рамках IPC-вызова.
- Вложения, сырые письма и вложения черновиков хранятся как блобы
  (content-addressed `BlobStore`: `<root>/<aa>/<sha256>`, карантин
  `<root>/trash/<sha256>-<16hex>`). Ссылки на blob хранятся в `messages`,
  `attachments`, `outbox` и `draft_attachments`; `blobs` — реестр известных
  блобов (`orphan_since`, `state`).
- Запись блоба и публикация ссылки: `BlobRepo::put_and_register` /
  `register_published` (3 попытки) — в транзакции сначала удаляется возможная
  строка очереди удаления по этому sha (захват блокировки записи SQLite), затем
  проверяется наличие файла на диске; если файла нет — `CoreError::BlobUnavailable`
  и откат. Если GC успел унести файл, повтор перезаписывает его и публикует
  заново; если строка очереди ещё есть, триггеры не дадут создать ссылку в
  обход очереди.
- Blob GC (`services/maintenance.rs`, `collect_garbage`; `recover_storage` —
  его алиас) двухфазный и восстановимый. Намерение удалить фиксируется строкой
  `blob_deletions (pending)` после проверки отсутствия ссылок во всех четырёх
  таблицах. Затем по одной строке: `pending → quarantined` (переименование
  финального файла в `trash/` внутри транзакции; при появлении ссылок файл
  возвращается и строка удаляется), `quarantined → deleted` (удаление строки
  `blobs`, состояние `deleted`), затем вне транзакции удаляется файл из
  `trash/` и только после этого — строка очереди. Ошибка файловой системы или
  БД оставляет строку для повторной попытки при следующем запуске. Все имена
  карантина валидируются (только `<64hex>-<16hex>`), удаление возможно только
  внутри `BlobStore`. Удаление сирот — после окна `ORPHAN_WINDOW_SECS` (24 ч),
  неизвестных файлов — после `TEMP_FILE_MAX_AGE_SECS` (1 ч); возраст сам по себе
  без проверки ссылок ничего не удаляет.
- Глобальные настройки хранятся в таблице `settings` (ключ–значение):
  `privacy.one_click_confirm` (по умолчанию `true`),
  `privacy.auto_load_images` (по умолчанию `false`), `notifications.new_mail`
  (по умолчанию `true`).

## 5. Доменная модель и IPC

- `AccountKind::Gmail` и `AuthKind::OAuth2` существуют в типах/схеме;
  `add_imap_account` всегда создаёт `kind = "imap"`, `auth_kind = "password"`
  (`services/accounts.rs`). `AccountRecord.auth_kind` типизирован как
  `AuthKind` и отдаётся в `AccountView` (`authKind`); неизвестное значение из
  БД — `CoreError::Integrity`. Парольные IMAP/SMTP/черновики/IDLE/удаление
  проверяют `auth_kind = password` до чтения секрета (`password_secret_ref` /
  `require_password_auth` в `adapters/sqlite/accounts.rs`), поэтому секрет
  OAuth-аккаунта не может попасть в парольный сценарий. OAuth-аккаунт
  создаётся/переавторизуется через `services/oauth/flow.rs` (`OAuthService`);
  из UI путь идёт через IPC-команды `commands/oauth.rs` и
  `GoogleLoginController` (`rustmail-app/src/oauth.rs`). Вариант
  `MessageLocation::Gmail { id }` нужен для будущего маппинга меток, код его
  не создаёт.
- Транзакции используются в репозиториях/сервисах для связанных изменений;
  ошибки ядра — `CoreError` (`Database`, `Invalid`, `Unsupported`, `Protocol`,
  `Tls`, `Storage`, ...), для OAuth — `CoreError::OAuth(OAuthError)` с кодами
  `oauth_*` (отмена, таймаут, несовпадение state, отказ пользователя,
  `invalid_grant` → нужна переавторизация, временная недоступность и т.д.).
- Формат ошибок IPC: `CommandError { code, message }` (`commands/error.rs`);
  frontend получает объект с `code` и `message`.
- Все IPC-команды зарегистрированы одним списком в `crates/rustmail-app/src/lib.rs`
  (49 команд):

| Модуль | Команды |
|---|---|
| accounts | `list_accounts`, `verify_imap_account`, `add_imap_account`, `refresh_account_mailboxes`, `delete_account` |
| messages | `list_messages`, `count_messages`, `sync_mailbox`, `sync_account`, `mark_message_seen`, `mark_messages_seen`, `mark_mailbox_seen`, `move_messages`, `move_mailbox_messages`, `restore_from_trash`, `delete_forever`, `message_body`, `load_remote_images` |
| drafts | `list_drafts`, `get_draft`, `save_draft`, `sync_draft`, `delete_draft`, `attach_draft_file`, `remove_draft_attachment`, `list_draft_attachments` |
| mail_send | `set_smtp_settings`, `verify_smtp_settings`, `send_message` |
| newsletter | `newsletter_one_click`, `newsletter_open_mailto`, `newsletter_messages`, `block_sender`, `unblock_sender`, `list_blocked_senders` |
| settings | `get_app_settings`, `set_app_settings`, `send_test_notification` |
| save_dialog | `save_attachment`, `pick_attachment_files` |
| link | `open_link`, `split_text_links` |
| oauth | `get_google_oauth_config` (`{ configured }`), `start_google_login`, `cancel_google_login` |
| app | `app_info` |
| demo | `mailbox_snapshot` (временная, см. §12) |
| spike | `link_spike_fixture` (временная, см. §12) |

События backend → frontend: `account-synced` (`{ accountId }`) после успешной
синхронизации аккаунта; `google-login-finished` (`{ attemptId, status,
accountId, email, code, message }`) о завершении попытки входа Google OAuth
(без токенов, authorization code, state и URL).

## 6. Сетевые адаптеры и безопасность

### IMAP

- Собственный клиент: `adapters/imap/proto.rs` (протокол) и `imap/mod.rs`
  (соединение). Никакой сторонней IMAP-библиотеки нет.
- Транспорт: `TcpStream` + `rustls` (`webpki-roots`), обязательная проверка
  сертификата; implicit TLS или `STARTTLS`. Незашифрованный `LOGIN` не
  допускается. Таймауты: connect 15 с, read/write 20 с.
- Команды: `CAPABILITY`, `STARTTLS`, `LOGIN`, `LIST`, `SELECT`, `APPEND`,
  `UID FETCH` (тела и флаги), `UID STORE`, `UID MOVE` (иначе `UID COPY` +
  `\Deleted` + `UID EXPUNGE`), `EXPUNGE`/`UID EXPUNGE`, `IDLE`/`DONE`, `LOGOUT`.
- Не реализованы: `AUTHENTICATE XOAUTH2`, серверный `SEARCH`, `NAMESPACE`,
  `CONDSTORE`/`QRESYNC`, `CREATE`/`RENAME`/`DELETE` папок.
- Ограничение размера письма: слишком большие ответы попадают в
  `FetchOutcome.failures`, а не сохраняются.

### SMTP

- `lettre` 0.11.26, implicit TLS или STARTTLS, обязательная проверка
  сертификата, `AUTH PLAIN`/`LOGIN` по паролю. Таймаут 30 с.
- `XOAUTH2` отсутствует. Отправка не повторяется автоматически: при
  неопределённом результате возвращается `SendReport::Indeterminate`.
- Копия в «Отправленные» сохраняется отдельно через IMAP `APPEND`
  (`SentCopy::Saved | Failed | NoSentFolder`).

### HTTPS / TLS

- `adapters/https.rs` — минимальный HTTP/1.1 поверх `rustls` для One-Click
  отписки (RFC 8058): только HTTPS, проверка публичного IP, без cookies,
  ограниченные редиректы (один шаг 307/308 на тот же хост), URL не пишутся в
  логи. Для OAuth token endpoint тот же модуль даёт form-POST
  (`application/x-www-form-urlencoded`) без редиректов, с ограничением размера
  ответа и классификацией ошибок транспорта; ответы не логируются.
- `services/images.rs` — загрузка внешних изображений через собственный HTTPS:
  только http/https, проверка публичных IP (SSRF), лимиты размера и редиректов,
  переключатель «Спрашивать каждый раз» / «Загружать автоматически».
- TLS доверяет встроенному `webpki-roots`, а не системному хранилищу Windows.

### Секреты

- `adapters/secrets.rs`: `WindowsSecretStore` вызывает Windows Credential
  Manager напрямую через `windows-sys` (`CredWriteW`, `CredReadW`,
  `CredDeleteW`, `CredFree`), тип `CRED_TYPE_GENERIC`.
- Имена записей: `rustmail:<account_id>` (IMAP-пароль),
  `rustmail-smtp:<account_id>` (SMTP-пароль) и
  `rustmail-oauth:<account_id>:v{n}` (OAuth-секрет с refresh token). В SQLite —
  только ссылки `secret_ref` / `smtp_secret_ref` / `oauth_secret_ref` и версия
  `oauth_secret_version`; пароли и токены не возвращаются во frontend и скрыты
  в `Debug`.
- Для тестов есть in-memory реализация `SecretStore`.
- OAuth-секрет пишется в SecretStore до CAS-переключения ссылки в SQLite;
  проигравший гонку не удаляет ключ победителя. Удаление OAuth-аккаунта
  атомарно фиксирует ссылку на секрет в `oauth_secret_deletions`, после чего
  секрет удаляется из SecretStore, а строка очереди снимается только после
  успешного удаления. При старте (`setup.rs`) и в `AccountService` очередь
  повторяется; ключ удаляется, только если принадлежит этому аккаунту
  (`rustmail-oauth:{account_id}:v{n}`). Парольные сценарии OAuth-секрет не
  читают.

### OAuth 2.0 (Google Desktop Public Client)

- Реализовано в `services/oauth/`: `provider.rs` (endpoints, scopes текущего
  этапа — только `openid`, `email`, `profile`; compile-time Client ID и Client
  Secret из `RUSTMAIL_GOOGLE_CLIENT_ID` / `RUSTMAIL_GOOGLE_CLIENT_SECRET`, без
  них — `oauth_not_configured`), `google.rs` (клиент на
  `oauth2` 5.0.0: Authorization Code + PKCE S256, state, разбор ошибок token
  endpoint и OIDC userinfo), `callback.rs`, `http_client.rs` (трейт
  `AsyncHttpClient` поверх HTTPS-адаптера), `token_manager.rs`, `flow.rs`
  (`OAuthService`).
- Идентичность аккаунта — проверенный OIDC `sub` из userinfo
  (`https://openidconnect.googleapis.com/v1/userinfo`, TLS, ответ должен быть
  JSON с валидным `sub` и подтверждённым email); email используется только как
  адрес/отображаемое значение. ID token не проверяется и не принимается как
  доказательство личности. Уникальность — индекс
  `(oauth_provider, oauth_subject)`.
- Callback: loopback-listener на `127.0.0.1:0` (не `localhost`), путь
  `/callback`, таймаут 300 с, одноразовая обработка; не-GET (405), чужой путь
  (404) и чужой Host (400) отвечают, но ожидание не завершают; отмена
  вызывающей задачи и несовпадение `state` возвращают `oauth_*`-ошибку.
- HTTP-границы OAuth: только фиксированные HTTPS-endpoints Google, таймаут
  20 с, без редиректов; ответ token endpoint обязан быть JSON; ошибки
  классифицируются в безопасные категории (`InvalidGrant`, `Denied`,
  `Unavailable`, `Protocol`), тела ответов и токены в ошибки/логи не
  попадают.
- Токены: `TokenManager` держит access token в памяти, refresh token — в
  SecretStore; обновление сериализуется общим per-account мьютексом (общим для
  `TokenManager` и `flow.rs`), новый секрет сначала сохраняется в SecretStore и
  затем CAS-переключается в SQLite по `oauth_secret_ref` +
  `oauth_secret_version`. `invalid_grant` переводит аккаунт в
  `reauth_required`.
- Запуск из UI: `AccountManager.svelte` показывает только кнопку «Подключить
  Google» (Client ID и Client Secret в UI не вводятся, `get_google_oauth_config`
  отдаёт лишь `{ configured }`), запускает вход
  (`start_google_login` → `GoogleLoginController::start` → `begin_gmail`,
  открытие authorization URL в системном браузере через узкий allowlist
  `validate_google_oauth_url`: HTTPS, `accounts.google.com`,
  `/o/oauth2/v2/auth`) и отменить активную попытку
  (`cancel_google_login(attemptId)`). Одновременно допустима одна попытка
  (`oauth_in_progress`); результат приходит событием `google-login-finished`
  только с `attemptId`, статусом, `accountId`, `email`, `code`, `message` —
  без токенов, authorization code, state и URL. Ошибка браузера —
  `oauth_browser_failed`; listener закрывается при завершении, отмене и ошибке.
- Не реализовано: Gmail REST API Sync/History, IMAP/SMTP `XOAUTH2`, Microsoft
  365, отзыв токенов (см. §11). Реальная авторизация Google на живых endpoints
  проверялась ранее вручную на установленной Windows-сборке (аккаунт
  подключился); после переноса credentials в compile-time конфигурацию (0.41)
  требуется повторная ручная проверка.

### HTML, ссылки, внешнее содержимое

- Входящий HTML санитизируется `ammonia` (`adapters/mime.rs`): разрешённый
  набор тегов/атрибутов, ссылки получают `rel="noopener noreferrer nofollow"`,
  скрипты и неизвестные схемы удаляются; дополнительно разрешены `data:` и
  `cid:` для изображений.
- Просмотр — в sandbox-iframe (`MessageFrame.svelte`), документ собирается
  `commands/html.rs` с CSP без внешних источников и скриптов.
- Внешние изображения по умолчанию заблокированы; загружаются по кнопке или
  автоматически согласно настройке.
- Ссылки: `commands/link.rs` разбирает URL через `url::Url`, пропускает только
  `http`/`https`/`mailto`, показывает полный адрес в нативном диалоге
  `MessageBoxW` и открывает через `ShellExecuteW` только после согласия.
  Frontend не имеет прав на прямое открытие ссылок.
- One-Click отписка (RFC 8058): подтверждение перед каждым POST включено по
  умолчанию (настройка `privacy.one_click_confirm`), при отключении POST отправляется
  только после явного нажатия «Отписаться»; без действия пользователя запрос не
  отправляется. URL отписки не логируются.

### Уведомления и нативные окна

- Windows Toast реализован через WinRT (`windows` 0.62.2) в
  `rustmail-app/src/notifications.rs`, с регистрацией AUMID ярлыком.
- Диалоги выбора файлов (`pick_attachment_files`, IPC-команда) и сохранения
  вложений (`save_attachment`, IPC-команда) используют WinAPI через
  `windows-sys`: `GetOpenFileNameW` и `GetSaveFileNameW` соответственно.
  `pick_save_path` (`commands/save_dialog.rs`) — внутренняя функция, а не
  зарегистрированная IPC-команда. Плагины
  `tauri-plugin-dialog`/`opener`/`notification` не подключены.

## 7. Синхронизация

- `SyncService` (`services/sync.rs`): инкрементальная синхронизация IMAP по
  UID-курсорам, разбор MIME, сохранение писем и вложений, флаги, папки и роли,
  дедупликация, уведомления о новых письмах.
- `SyncCoordinator` (`services/sync_coordinator.rs`) не даёт параллельно
  запускать ручную и фоновую синхронизацию одного аккаунта.
- `BackgroundSyncManager` (`services/background_sync.rs`): цикл Tokio с тиком
  15 с; интервал по умолчанию 15 минут, настраиваемый в `[60 с, 6 ч]`; пауза
  перед первым запуском 5 с, таймаут аккаунта 10 минут, повтор с
  экспоненциальной паузой 1–30 минут.
- `IdleWatcher` (`services/idle_watcher.rs`): IMAP `IDLE` для `INBOX` (если
  сервер поддерживает `IDLE`), при событии запускает синхронизацию через
  координатор; при отказе/отсутствии IDLE работает периодическая синхронизация.
- Все аккаунты обрабатываются как IMAP; диспетчеризации по типу провайдера нет.

## 8. Отправка, черновики, вложения

- `send_message` (`commands/mail_send.rs`, `services/mail_send.rs`) валидирует
  адреса и заголовки (защита от CRLF-инъекций), собирает MIME, отправляет
  через SMTP, затем пытается сохранить копию в «Отправленные» через IMAP
  `APPEND`. Лимит полезной нагрузки — 35 МБ.
- Черновики хранятся в SQLite (`drafts`, `draft_attachments`, миграции
  0008–0010), вложения — в `BlobStore`; есть автосохранение и синхронизация
  черновика с сервером (IMAP APPEND в папку черновиков).
- Вложения при получении сохраняются в блобы; скачивание — через
  `save_attachment` с нативным диалогом.
- Автоматической очереди исходящих (`outbox`-worker) нет.

## 9. Поиск

- FTS5-схема, репозиторий `adapters/sqlite/search.rs` и тесты
  `crates/rustmail-core/tests/search.rs` существуют на уровне ядра
  (`search_messages`).
- IPC-команды и UI поиска нет; в интерфейсе доступны только локальные фильтры
  списка писем (все/непрочитанные/прочитанные/с вложениями).

## 10. Аккаунты и провайдеры (факт)

- Добавление через IPC/UI: ручной IMAP/SMTP (`verify_imap_account`,
  `add_imap_account`, `set_smtp_settings`, `verify_smtp_settings`) — рабочий
  сценарий без изменений; и Google OAuth (`start_google_login`, отмена
  `cancel_google_login`) через
  `OAuthService`/`GoogleLoginController`. OAuth-аккаунт не получает парольных
  действий в списке (SMTP/обновление папок скрыты).
- Удаление, обновление списка папок, блокировка отправителей, настройки
  приватности, тестовое уведомление.
- Нет редактирования аккаунта, смены пароля, статуса подключения per-account,
  предустановленных профилей провайдеров (Mail.ru работает как обычный ручной
  IMAP/SMTP; подсказка `smtp.mail.ru` есть только в форме).
- Папки: чтение и операции с письмами (перемещение, архив, корзина,
  восстановление, удаление навсегда). Создания/переименования/удаления папок
  нет.
- Контакты отсутствуют.

## 11. Gmail и Outlook (частично реализовано)

- Реализовано (OAuth Infrastructure, Google Desktop Public Client):
  Authorization Code Flow + PKCE S256 через `oauth2` 5.0.0, системный браузер и
  loopback callback `http://127.0.0.1:{port}/callback`, обмен кода на токены,
  обновление и ротация refresh token, OIDC-идентификация по `sub` из userinfo,
  хранение OAuth-секрета в SecretStore и безопасное удаление через очередь
  `oauth_secret_deletions` (см. §6). Аккаунт с `auth_kind = oauth2` хранится в
  `accounts` (миграция `0013`) и создаётся по цепочке из UI:
  `start_google_login` (Client ID/Secret заданы при сборке) → системный
  браузер → loopback callback.
  Запрашиваемые scopes — только `openid`, `email`, `profile`. В authorize URL
  передаётся `prompt=select_account consent`: пользователь выбирает
  Google-аккаунт при каждом входе, `consent` сохраняет выдачу refresh token.
  Несколько Google-аккаунтов допускаются одновременно (уникальность по
  `(oauth_provider, oauth_subject)`): новый `sub` добавляет запись, повторное
  подключение того же `sub` переавторизует существующую без дубликата.
- Не реализовано: Gmail REST API и History API (`users.history.list`, Full
  Sync, `gmail_history_id` как рабочий курсор) — колонки `gmail_*` остаются
  резервом схемы; фоновые циклы и синхронизация по-прежнему идут только через
  IMAP. `XOAUTH2` в IMAP и SMTP отсутствует. Outlook/Microsoft 365 не
  поддерживается.
- Отзыв токенов (revocation endpoint) не реализован.
- Реальная авторизация Google на живых endpoints ранее проверялась вручную на
  установленной Windows-сборке (v0.18/v0.71: аккаунт подключился). После
  перехода на compile-time конфигурацию (0.41) требуется повторная ручная
  проверка на сборке с `RUSTMAIL_GOOGLE_CLIENT_ID` и
  `RUSTMAIL_GOOGLE_CLIENT_SECRET`.
- Спецификация — `docs/oauth-architecture.md` v0.19 (реализованная часть —
  Google OAuth Infrastructure и минимальный запуск из UI; Gmail REST Sync,
  XOAUTH2, Microsoft 365, `oauth_tenant_id` и Graph `/me` остаются проектом). Принятые решения по
  библиотеке — `docs/adr/0003-oauth2-library-choice.md` (Accepted:
  `oauth2 = "=5.0.0"`, `default-features = false`, транспорт — собственный
  HTTPS-адаптер; самописные PKCE и OAuth-протокол запрещены).
- Открытые вопросы проекта v0.13: live-проверка Google OAuth, listener/redirect
  Microsoft; гарантия свежести снимка `messages.get` в Gmail History
  документацией Gmail API не подтверждена, поэтому модель v0.10 на неё не
  опирается — вопрос снят как блокирующий (§11.1.1, §21 п. 9). Безопасный Blob
  GC (этап 0.58, двухфазный с карантином, см. §4) реализован; очистка
  поколений Gmail-синка не реализована, так как сам Gmail-синк отсутствует.

## 12. Временные demo/spike-компоненты

На этапе аудита подтверждено наличие временных элементов; они не удалены:

- `crates/rustmail-app/src/commands/demo.rs`:
  - `mailbox_snapshot` зарегистрирована в IPC (одна из 49 команд), но в
    текущем UI (`src/`) не вызывается.
  - `message_body` в этой же команде **не** зарегистрирована и не используется
    UI; её назначение — демонстрационный доступ к телу письма.
- `crates/rustmail-app/src/commands/spike.rs`:
  - `link_spike_fixture` зарегистрирована в IPC и используется компонентом
    `LinkSpike.svelte` (кнопка демонстрации ссылок в UI), строки
    `spike.fixtureError` и др. в `src/lib/i18n.ts`. В пользовательском
    интерфейсе присутствуют технические названия «Спайк» — это предмет
    будущей финальной очистки, сейчас не исправляется.
- `commands/link.rs` содержит исторический комментарий «Спайк 2.1», хотя сама
  команда `open_link`/`split_text_links` — рабочая функция.
- Перед удалением demo/spike нужно: проверить ссылки в `src/App.svelte`,
  `src/lib/api.ts`, `src/lib/types.ts`, `src/lib/i18n.ts`, компоненте
  `LinkSpike.svelte`, тестах и Node-тестах, затем убрать регистрацию команд,
  компоненты и мёртвые модули; отдельно — заменить пользовательские тексты
  «Спайк» на нейтральные.

## 13. Тесты, сборка, CI, документация

- Rust: модульные тесты в `rustmail-core`, интеграционные в
  `crates/rustmail-core/tests/` (аккаунты, синхронизация, отправка, черновики,
  поиск, обслуживание и др.). Последний подтверждённый прогон на рабочем дереве
  с OAuth Infrastructure и минимальным UI-запуском Google OAuth (поверх
  `e2cbfb5`, без коммита): 372 passed, 0 failed (`cargo test --workspace
  --offline --locked`, включая 9 тестов прикладной границы в
  `crates/rustmail-app/src/oauth.rs`); также проходят `cargo clippy
  --workspace --all-targets --offline --locked -- -D warnings` и `cargo fmt
  --all -- --check`. Ручная проверка на реальном Google endpoint не проводилась.
- Node: 13 файлов `tests/*.test.ts` (`node --test --test-isolation=none
  tests/*.test.ts`), последний подтверждённый прогон: 137 passed, 0 failed.
- Проверки типов и сборка: `npm run check`, `npm run build`.
- Сборка Windows: `tauri.conf.json` настроен на `nsis`, MSI не настроен;
  установщик ни разу не собирался, подписи кода нет.
- CI (`.github/`) отсутствует.
- `README.md` и `LICENSE` отсутствуют (лицензия в `Cargo.toml` указана как MIT).
- Git: два коммита (`b9273bc`, `e2cbfb5`), remote не настроен.

## 14. Технический долг и устаревшие комментарии

- `commands/html.rs` содержит комментарий о санитизации «на Этапе 5», хотя
  HTML уже санитизируется в `adapters/mime.rs`; `commands/link.rs` — комментарий
  «Спайк 2.1».
- Отличия приложения от первоначального плана зафиксированы в ADR 0002.
- Текущие планы развития перечислены в README.
