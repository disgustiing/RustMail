# RustMail — архитектурная спецификация OAuth 2.0 (Google и Microsoft)

> Актуальное ограничение: Google Desktop OAuth [не поддерживает incremental authorization для installed apps](https://developers.google.com/identity/protocols/oauth2/native-app). Упоминания `include_granted_scopes=true` ниже описывают старый read-only flow; новый write consent запрашивает полный набор scopes. Desktop `client_secret` в бинарнике не является конфиденциальным секретом.

Текущая реализация повторного согласия: для существующего Gmail-аккаунта отдельное действие запрашивает `openid email profile gmail.modify` без incremental-параметра. `gmail.modify` — restricted scope для чтения, управления письмами/метками, отправки и черновиков; безвозвратное удаление им не разрешено. Token endpoint должен вернуть фактический `scope`; отсутствие или неполный набор не подтверждает режим. OIDC `sub` должен совпасть с сохранённым аккаунтом. Для долгосрочного режима записи требуется новый refresh token: прежний может не иметь новых прав. SQLite `gmail_permissions` хранит `read_write` только после атомарного переключения ссылки на новый секрет; отсутствие записи означает безопасный `unknown`. Публичное использование restricted scope требует применимых проверок Google. [Scopes](https://developers.google.com/workspace/gmail/api/auth/scopes).

Повторный вход с тем же OIDC `sub` может сохранить прежний refresh token, когда новый не выдан; переход именно к `read_write` в таком случае отклоняется, поскольку права прежнего долгосрочного секрета не подтверждены. Gmail API-запись реализована для отправки и черновиков (§11.4), а также ответов/пересылки (`messages.send` с `threadId`), статусов `UNREAD`, архива (`-INBOX`), спама (`+SPAM`), корзины (`messages.trash`/`messages.untrash`) через `messages.modify`/`messages.trash`/`messages.untrash`; безвозвратное удаление при `gmail.modify` недоступно. Реальные вызовы Google API не проверялись.

Обычное переподключение через «Добавить Google» запрашивает только OIDC. Если при этом выдан новый refresh token, ссылка на него и сброс старого подтверждения Gmail-разрешений выполняются в одной SQLite-транзакции. OIDC-only access token не используется для Gmail API. Если новый refresh token не выдан, прежний секрет остаётся, а TokenManager получает Gmail access token через него. Эти сценарии проверены локальными тестами с mock OAuth; реальное поведение Google ещё не подтверждено.

Версия документа: 0.21 · Дата: 25.12.2026 · Статус: **OAuth Infrastructure (Google) реализована; Google OAuth Client (Client ID и Client Secret) задаётся разработчиком при сборке через `RUSTMAIL_GOOGLE_CLIENT_ID` и `RUSTMAIL_GOOGLE_CLIENT_SECRET`; пользователь не вводит credentials и подключает Google одной кнопкой; PKCE S256, state, scopes и мультиаккаунтность без изменений; Gmail REST Sync реализован (read, отправка/черновики, reply/forward, read/unread, archive, spam, trash/restore), Microsoft — проект**.
Предыдущая версия: 0.20 (Gmail REST write: ответы/пересылка, управление письмами, UI-кнопки).

Что изменилось в 0.21 (финальный аудит Gmail REST write):

- Подтверждён контракт Gmail API v1: `messages.send` (`raw`+`threadId`), `drafts.create/get/update/delete` (`message.raw`+`message.threadId`), `messages.modify`, `messages.trash`/`untrash`; `Bcc` сохраняется в raw Gmail-пути (SMTP-путь не менялся); `messages.send` не повторяется при неопределённом результате, идемпотентные `modify`/`trash`/`untrash` и черновики — с ограниченным повтором.
- Восстановление из корзины идёт через `messages.untrash` (+ `+INBOX`/`-SPAM` при необходимости) без снятия `TRASH` через `modify`; `delete_draft` серверного черновика требует подтверждённый `gmail.modify`.
- Тесты `tests/gmail_write.rs` — 21 (mock Gmail API + временная SQLite); реальные Google API не проверялись.

Что изменилось в 0.19 (credentials Google OAuth — только конфигурация разработчика):

- **Пользователь больше не вводит Client ID и Client Secret.** Оба значения
  задаются разработчиком при сборке: `RUSTMAIL_GOOGLE_CLIENT_ID` и
  `RUSTMAIL_GOOGLE_CLIENT_SECRET` (`option_env!` в
  `services/oauth/provider.rs`). Значения не попадают в исходники, SQLite,
  пользовательские настройки, UI, тестовые фикстуры и журналы; реальные
  credentials в репозитории не хранятся.
- **Валидация до открытия браузера.** `resolve_google_client_config` /
  `compiled_google_client_config` проверяют оба значения (trim, формат
  `client_id`, печатаемый ASCII `client_secret` ≤256). Отсутствие любого из
  них или некорректный формат → `oauth_not_configured`; частичная конфигурация
  не принимается, OAuth flow не запускается, браузер не открывается.
- **`GoogleOAuth`** строится из compile-time конфигурации
  (`GoogleOAuth::new(roots)`), хранит `client_id`/`client_secret` приватно,
  `Debug` скрывает секрет (`<redacted>`). `OAuthBackend::client_id()` отдаёт
  публичный client ID для authorization URL. `AuthType::RequestBody` для
  exchange и refresh сохранён.
- **`OAuthService`** больше не зависит от `SettingsRepo`; `begin_gmail`
  проверяет `client_id` бэкенда и при незаданной конфигурации возвращает
  `oauth_not_configured` до поднятия loopback listener.
- **IPC**: `get_google_oauth_config()` теперь возвращает только
  `{ configured: bool }` (без `clientId`); команды
  `set_google_oauth_client_id` и `delete_google_oauth_client_id` удалены.
  `start_google_login` / `cancel_google_login` и событие
  `google-login-finished` без изменений.
- **UI** (`AccountManager.svelte`, `api.ts`, `types.ts`, `i18n.ts`): удалены
  поле Client ID, кнопки сохранения/изменения/удаления Client ID и
  пользовательские инструкции про Google Cloud Console. Остались кнопка
  «Подключить Google», ожидание входа, отмена, результат, ошибка и сообщение
  «вход через Google недоступен в этой сборке» при `configured: false`.
- **Старая настройка SQLite `oauth.google.client_id`** больше не читается и не
  удаляется: она инертна, аккаунты, токены, OAuth-секреты и прочие `settings`
  не затрагиваются. Идентичность Google-аккаунта по-прежнему определяется
  стабильным OIDC `sub`.
- **Тесты**: `provider.rs` — полная/частичная/некорректная конфигурация,
  `oauth_not_configured`, отсутствие секрета в `Debug` и ошибках, соответствие
  compile-time окружению; `google.rs` — `from_config`, редактирование секрета в
  `Debug`, `client_id`/`client_secret` в теле exchange и refresh запросов;
  `flow.rs`/`accounts.rs` — `begin_gmail` без `client_id` → `oauth_not_configured`
  без аккаунтов и секретов, authorization URL с `client_id` бэкенда, PKCE S256,
  `state`, `access_type=offline`, `prompt=select_account consent`, scopes
  `openid email profile`; `rustmail-app/src/oauth.rs` — отказ до открытия
  браузера, игнорирование и сохранность старого ключа `oauth.google.client_id`.
- **Как задать переменные разработчику** (Windows PowerShell, перед запуском):
  `$env:RUSTMAIL_GOOGLE_CLIENT_ID = "..."; $env:RUSTMAIL_GOOGLE_CLIENT_SECRET = "..."`
  затем `npm run tauri dev` или `npm run tauri build` из корня проекта. Для
  release-сборки значения должны быть в окружении процесса сборки на момент
  компиляции `rustmail-core` (значения встраиваются в бинарник; изменение
  переменной требует пересборки). `client_id` — публичный идентификатор
  приложения; `client_secret` в Desktop-бинарнике извлекаем и защищённым
  секретом не является.
- **Ручная проверка**: реальный вход Google успешно проверялся ранее на
  установленной Windows-сборке (v0.18). После перехода на compile-time
  конфигурацию требуется повторная ручная проверка входа и добавления второго
  аккаунта в собранном приложении.

Что изменилось в 0.18 (исправление `client_secret is missing` при token exchange):

- Подтверждённая причина: в реальном входе Google вернул на token endpoint
  HTTP 400 `invalid_request` / `client_secret is missing.`. `oauth2` 5.0.0 с
  `BasicClient` без `client_secret` кладёт в тело формы только `client_id`
  (endpoint.rs) — секрет не отправляется вообще. Google token endpoint требует
  `client_secret` даже для OAuth-клиента типа Desktop app (RFC 8252 §8.5:
  это не защищённый секрет, но он обязателен в запросе). Все прочие параметры
  (PKCE verifier, `grant_type`, `code`, `redirect_uri`) передавались верно.
- Исправление: `provider.rs` читает `client_secret` из переменной окружения
  времени сборки `RUSTMAIL_GOOGLE_CLIENT_SECRET` (`option_env!`, значение
  проверяется: непустая печатаемая ASCII без пробелов, ≤256); пустая/незаданная
  переменная → `oauth_not_configured` в `GoogleOAuth::new` до открытия браузера.
  Значение не хранится в исходниках, SQLite settings, UI или Credential Manager
  и не передаётся frontend.
- `google.rs`: `build_token_client` добавляет `ClientSecret` и
  `AuthType::RequestBody`; используется в обмене кода и в refresh. HTTP Basic не
  используется: адаптер `RustmailOAuthHttp`/`post_form_with_timeout` отправляет
  только POST формы и не переносит заголовок `Authorization`. Authorization URL
  (`begin_authorization`) по-прежнему без `client_secret`.
- Тесты `google.rs`: тело exchange-запроса содержит `grant_type=authorization_code`,
  `code`, `redirect_uri`, `code_verifier`, `client_id`, `client_secret`; refresh
  содержит `grant_type=refresh_token`, `refresh_token`, `client_id`,
  `client_secret`; заголовка `Authorization` нет; диагностика отказа не содержит
  секрет, код и verifier; валидация секрета. PKCE S256, state, scopes
  (`openid`, `email`, `profile`) и мультиаккаунтность не менялись.

Что изменилось в 0.17 (диагностика отказа обмена кода и удаление Client ID):

- Token exchange: явной причины отказа в коде нет — запрос `oauth2` 5.0.0
  корректен (PKCE S256, `code`, `redirect_uri` побайтно, `client_id` в теле
  form-urlencoded без `client_secret`, `Content-Type`), транспорт
  `adapters::https::post_form_with_timeout` доходит до Google. Ранее любые
  отказы Google сводились к `oauth_exchange_failed` без деталей.
- Безопасная диагностика: `http_client.rs` разбирает ответы со статусом
  ошибки в `OAuthHttpError::Rejected { status, error, description }` /
  `InvalidErrorResponse(status)`; берутся только `error` (≤64, `[A-Za-z0-9_.-]`)
  и `error_description` (без управляющих символов, ≤200), прочие поля тела
  отбрасываются. `TokenDiagnostics { category, http_status, oauth_error,
  description }` и `TokenFailure { kind, diagnostics }` доходят до
  `OAuthFailureInfo` в `CoreError::OAuth(ExchangeRejected | UnavailableRejected)`;
  сообщение пользователю: «не удалось обменять код авторизации на токены
  (HTTP 400, invalid_grant, …)», IPC-код остаётся `oauth_exchange_failed`.
  Код авторизации, токены, verifier, state, client secret и полное тело
  ответа не логируются и в ошибки не попадают. Категории: `invalid_grant`,
  `invalid_client`, `invalid_request`, `unauthorized_client`,
  `unsupported_grant_type`, `invalid_scope`, `access_denied`, `oauth_error`,
  `http_status`, `invalid_response`, `network`, `timeout`, `protocol`.
- Удаление Client ID: `SettingsRepo::delete(key)` удаляет одну строку
  `settings`; IPC `delete_google_oauth_client_id` удаляет только
  `oauth.google.client_id` (при активной попытке входа — `oauth_in_progress`)
  и возвращает `{ configured: false, clientId: null }`. Аккаунты, OAuth-секреты
  и другие настройки не затрагиваются.

Что изменилось в 0.16 (исправление разбора Google callback):

- `callback.rs::parse_query` отклонял реальный redirect Google с ошибкой
  `oauth_callback_invalid`, потому что принимал только `code`, `state`,
  `error`, `error_description`, `error_uri`, `scope`. Теперь явно разрешены
  дополнительные параметры ответа Google: `iss`, `authuser`, `prompt`, `hd`.
  Неизвестные параметры по-прежнему отклоняются, проверка `state`, пути
  `/callback`, HTTP-метода GET, обязательных `code`/`state` (без дублей),
  обработка `access_denied` и защита от повторного использования не менялись.
- `oauth2` 5.0.0 не разбирает redirect URL: `flow.rs` передаёт в обмен только
  `code` и `state`, поэтому дополнительные параметры Google разбирает и
  отфильтровывает собственный обработчик loopback.
- Regression-тесты в `callback.rs`: callback с `scope`, `iss`, `authuser`,
  `prompt` и `hd`; отказ `access_denied` с дополнительными параметрами;
  отклонение callback без `code`/`state`, с дублем `code`, с неизвестным
  параметром и с одновременными `code` и `error`.

Что изменилось в 0.15 (выбор Google-аккаунта и несколько аккаунтов):
- Параметр authorize `prompt=select_account consent` (§4): `select_account`
  показывает выбор аккаунта Google при каждом запуске входа, `consent`
  сохранён для получения refresh token. Оба значения передаются одним
  параметром через пробел (формат Google).
- Несколько Google-аккаунтов (§14): схема и `OAuthService` уже допускают
  несколько строк — уникальность только по `(oauth_provider, oauth_subject)`.
  Новый `sub` создаёт новую запись, повторное подключение того же `sub` —
  переавторизация существующей записи без дубликата; другие аккаунты не
  затрагиваются. При ошибке вставки новой записи (например, email совпал с
  существующим аккаунтом) сиротский OAuth-секрет удаляется с постановкой в
  очередь при сбое удаления. Миграции не требовались.

Что изменилось в 0.14 (минимальная пользовательская цепочка Google OAuth):

- **Scopes текущего этапа** (§4.1): запрашиваются только `openid`, `email`,
  `profile`. `gmail.modify` убран до будущего проектирования Gmail REST Sync
  (тогда потребуется отдельный scope и повторное согласие пользователя).
  Gmail API scopes сейчас не запрашиваются.
- **Настройка Client ID**: IPC-команды `get_google_oauth_config` и
  `set_google_oauth_client_id` читают/пишут существующий ключ
  `oauth.google.client_id` в таблице `settings` через `SettingsRepo` и
  существующую валидацию `validate_client_id`; Client ID — публичный
  идентификатор, Client Secret не требуется.
- **Запуск из UI через IPC**: в `rustmail-app` добавлен
  `GoogleLoginController` (`src/oauth.rs`) — одна активная попытка;
  `start_google_login` проверяет Client ID, поднимает loopback listener
  (`OAuthService::begin_gmail`), открывает authorization URL в системном
  браузере через узкий allowlist (`validate_google_oauth_url`: только HTTPS,
  `accounts.google.com`, путь `/o/oauth2/v2/auth`, без credentials/порта/
  фрагмента) и ждёт callback в фоновой задаче; `cancel_google_login`
  отменяет попытку только по её `attempt_id`. Повторный запуск во время
  активной попытки — ошибка `oauth_in_progress`; ошибка открытия браузера —
  `oauth_browser_failed`. Результат приходит безопасным событием
  `google-login-finished` (`attemptId`, `status`, `accountId`, `email`, `code`,
  `message`); токенов, `code`, `state` и authorization URL в IPC нет.
- **UI**: в `AccountManager.svelte` — секция «Google-аккаунт»: поле Client ID
  (если не задан), кнопка «Подключить Google», состояние ожидания входа с
  кнопкой отмены, сообщения об успехе/отмене/ошибке; OAuth-аккаунт в списке
  отображается как Google-аккаунт без парольных действий.
- **Тесты**: прикладная граница (`rustmail-app/src/oauth.rs`) — сохранение и
  валидация Client ID, запуск, успешный результат без токенов в событии,
  отмена только своей попытки, параллельный/повторный запуск, отказ
  пользователя, ошибка callback/state, ошибка обмена, ошибка браузера,
  закрытие listener, отсутствие частичного аккаунта/секрета; allowlist
  authorization URL (`commands/link.rs`); точный набор OIDC scopes
  (`services/oauth/provider.rs`). Ручная проверка на реальном Google endpoint
  не проводилась.

Что изменилось в 0.13 (заключительная проверка OAuth Infrastructure; только
фактическое состояние, проектные разделы не переписаны):

- Реализация в коде: `services/oauth/` (`google.rs` — клиент на `oauth2` 5.0.0,
  PKCE S256; `callback.rs` — loopback `127.0.0.1:{port}/callback`, проверка
  state, 404/405/неверный Host не завершают ожидание; `http_client.rs` — поверх
  `adapters/https.rs::post_form_with_timeout`, без редиректов, с лимитом
  ответа; `token_manager.rs`; `flow.rs`), `adapters/https.rs`
  (`FormPostResponse`, `post_form_with_timeout`).
- Идентификация (уточнение §10.2): аккаунт привязан к `sub` из ответа OIDC
  userinfo (`https://openidconnect.googleapis.com/v1/userinfo`), полученного
  по HTTPS access token; проверяются HTTP 200, JSON Content-Type, строгий JSON,
  `sub` (1–255 символов `[A-Za-z0-9._-]`), `email` и `email_verified == true`.
  ID token/JWT не используется и не принимается как доказательство личности;
  email — адрес и отображаемая информация, при переавторизации того же `sub`
  email обновляется. Переавторизация с другим `sub` отклоняется
  (`CallbackInvalid`), даже если email совпадает.
- Миграции: `0013_oauth_accounts.sql` — `oauth_provider`, `oauth_subject`
  (уникальный индекс по провайдеру и `sub`), `oauth_secret_ref`,
  `oauth_secret_version`, `oauth_status`; `0014_oauth_secret_deletions.sql` —
  очередь `oauth_secret_deletions (secret_ref PK, account_id, created_at)`.
- Ротация refresh token (§12, фактическое уточнение): ключ версии
  `rustmail-oauth:{account_id}:v{n}`; новый секрет записывается до CAS
  `switch_oauth_secret(старая ссылка+версия → новая)`; ротация в
  `TokenManager` и переавторизация в `OAuthService::switch_refresh_token`
  сериализуются общим per-account мьютексом `TokenManager::lock_account`;
  задача сохранения продолжает работу при отмене вызывающей задачи; при
  проигрыше CAS секрет, на который уже ссылается аккаунт, не удаляется; при
  сбое удаления старый/неиспользованный секрет ставится в очередь.
  Единая модель `account_op → lifecycle_lock` из §12.1 в коде не реализована:
  используются per-account async-мьютекс и атомарные SQLite-транзакции.
- Удаление OAuth-секретов (§14, фактическое уточнение): `account`-строка
  удаляется атомарно (`DELETE ... RETURNING`) вместе с постановкой в очередь
  актуальной на момент удаления ссылки; ключ проверяется на принадлежность
  аккаунту (`rustmail-oauth:{account_id}:v{n}`, n ≥ 1); повтор очереди при
  старте (`AccountService::retry_pending_secret_deletions`) удаляет только
  корректные ключи этого аккаунта, чужие/неизвестные/парольные ключи
  пропускает; удаление идемпотентно, ошибка Credential Manager оставляет
  запись в очереди до следующего запуска.
- Тесты: 363 passed (`cargo test --workspace --offline --locked`), включая
  новые интеграционные тесты в `crates/rustmail-core/tests/accounts.rs` и
  модульные в `google.rs`, `http_client.rs`, `callback.rs`, `domain/account.rs`.

Что изменилось в 0.12 (этап подключения зависимости; OAuth-логика не писалась):
`oauth2` 5.0.0 подключена как зависимость `rustmail-core`
(`version = "=5.0.0"`, `default-features = false`), `Cargo.lock` обновлён
штатным Cargo. Crate получен из официального `static.crates.io` (TLS cargo
в среде заблокирован schannel-ошибкой `SEC_E_NO_CREDENTIALS`), SHA-256 архива
сверен с checksum официального sparse-индекса crates.io, crate размещён в
стандартном кэше `~/.cargo/registry`, запись кэша sparse-индекса построена из
официального ответа `index.crates.io/oa/ut/oauth2`. Проверки по исходникам
версии 5.0.0 сняли «[проверить]» из §2: MSRV 1.65 (≤ 1.85), PKCE S256
(`new_random_sha256`), произвольные эндпоинты (`set_auth_uri`/`set_token_uri`),
публичные трейты `SyncHttpClient`/`AsyncHttpClient` (`src/endpoint.rs`) без
включённого HTTP-бэкенда. Проверки: `cargo check --workspace --all-targets
--offline --locked` и `cargo check --workspace --all-targets --locked` —
успешно; `cargo test --workspace --offline --locked` — 321 passed, 0 failed;
`cargo tree -i oauth2` и `cargo tree -e features -i oauth2` — только
`rustmail-core → rustmail-app`, HTTP-бэкенд библиотеки не включён.
Обновлены §2, §19; положения v0.11 сохранены.

Изменения 0.11 (только документация): ADR 0003 переведён в статус
«принято» (20.12.2026) — выбрана библиотека `oauth2` 5.0.0, самописная
реализация PKCE и OAuth-протокола не допускается. Библиотека выбрана, но ещё
не подключена: crates.io недоступен для `cargo` в текущей среде, поэтому
реализация OAuth заблокирована получением зависимости. Обновлены §0, §2,
§19, §20, §21; положения v0.10 сохранены.

Изменения 0.10 (проектирование безопасной модели Gmail History без изменений
кода; HEAD `e2cbfb50346c82750c9404b1b4e5c8b62399a7d1`; Gmail REST Sync и OAuth
не реализуются, миграции не создаются):
- §11.1.1: заблокированное отложенное разрешение (`dirty` + финальный
  `messages.get`) заменено моделью «History как журнал дельт меток»:
  `labelsAdded`/`labelsRemoved` применяются напрямую как set/unset пары
  `(message, label)` в хронологическом порядке History-записей; `messages.get`
  используется только для содержимого и базового снимка нового письма в точке
  его создания (или как базовый снимок Full Sync) и никогда не заменяет метки
  существующего письма; неоднозначная пара сохраняется в SQLite
  (`message_label_uncertainty`, проект следующей свободной миграции) и не
  маскируется успешной синхронизацией; приведены подтверждённые гарантии
  Gmail API, доказательство сохранности изменений, семантика cursor,
  сравнение вариантов и остаточные ограничения;
- §11.1/§11.1.2/§11.2: правила применения событий, восстановления и финальной
  транзакции приведены к модели журнала дельт;
- §19: тесты переписаны под журнал дельт и отсутствие потери изменений;
- §20/§21: отклонённые варианты и открытые вопросы актуализированы; п. 9
  (свежесть снимка `messages.get`) снят как блокирующий — модель от этой
  гарантии не зависит; п. 10 уточнён (хронологический порядок History
  подтверждён и используется моделью);
- §22: добавлены ресурсы `users.history`, `users.messages`, discovery-документ
  Gmail API v1 (сверено 20.12.2026).

Изменения 0.9 (целевая документационная корректировка, без изменений кода; HEAD
`e2cbfb50346c82750c9404b1b4e5c8b62399a7d1`; изменялись только
`docs/oauth-architecture.md`, `docs/PROJECT_STATE.md` и `docs/architecture.md`;
`M RustMail_TZ.md` — ранее существовавшее изменение, этапом 0.9 не
затрагивалось):
- §11.1.1: свежесть снимка `messages.get` (не старше обработанных записей
  History) явно выделена как обязательное условие безопасности алгоритма
  отложенного разрешения конфликтов, а не как доказанное свойство Gmail API;
  подтверждения такой гарантии в официальной документации не найдено;
  реализация механизма и продвижение cursor при наличии `dirty`-писем
  заблокированы до подтверждения свежести либо появления не зависящего от неё
  алгоритма (§21 п. 9);
- §19: удалено утверждение о безопасности устаревшего снимка (`messages.get`
  старше `R11`–`R14`); зафиксировано, что устаревший снимок не должен
  приводить к продвижению cursor и потере изменений;
- §21: добавлен блокирующий вопрос п. 9 о гарантии свежести `messages.get`;
  прежние пункты 9–19 перенумерованы в 10–20, перекрёстные ссылки обновлены;
  в п. 20 (`Message.historyId`) учтено, что страницы документации открылись,
  но семантика поля для сравнения не подтверждена;
- ADR 0003 не менялся; положения v0.8 и ранее сохранены.

Изменения 0.8 (документационная ревизия, без изменений кода; HEAD
`e2cbfb50346c82750c9404b1b4e5c8b62399a7d1`; в рамках этапа 0.8 изменялись
только `docs/oauth-architecture.md`, `docs/PROJECT_STATE.md` и
`docs/architecture.md`; `M RustMail_TZ.md` в рабочем дереве — ранее
существовавшее изменение, этапом 0.8 не затрагивалось):
- §11.1.1: снято небезопасное немедленное разрешение конфликта
  `labelsAdded`/`labelsRemoved` через `messages.get` (снимок может быть новее
  последующих records R11–R14, и их применение откатывало бы метки). Введено
  отложенное разрешение: конфликтные письма (и письма с более ранним снимком
  `messagesAdded` над последующими событиями) помечаются `dirty`, их события
  в истории пропускаются; после последней страницы, до финальной транзакции,
  для каждого `dirty`-письма выполняется `messages.get` и полная замена меток;
  cursor не продвигается, пока конфликт не разрешён;
- §12: уточнён контракт результата фоновой задачи сохранения (отменённый IPC-
  вызов, кэш access token, `RefreshOutcome`, следующий запрос, ошибка фоновой
  задачи, успех без вызывающего);
- §19: обновлены и добавлены тесты временной согласованности конфликта и
  контракта результата;
- §21: исправлена перекрёстная ссылка §21.5 (п. 18 вместо п. 17); добавлен
  открытый вопрос о семантике `Message.historyId`; актуализирована версия в
  п. 8;
- история v0.7 ниже уточнена: в рамках этапа 0.7 изменялись только
  перечисленные документы `docs/`;
- ADR 0003 не менялся (статус «предложено»); положения v0.6 и v0.7 сохранены.

Изменения 0.7 (документационная корректировка, без изменений кода; HEAD
`e2cbfb50346c82750c9404b1b4e5c8b62399a7d1`; в рамках этапа 0.7 изменялись
только `docs/oauth-architecture.md`, `docs/PROJECT_STATE.md` и
`docs/architecture.md`; `M RustMail_TZ.md` — ранее существовавшее изменение,
этапом 0.7 не затрагивалось):
- §12/§13: отмена async-задачи после получения нового refresh token — сетевая
  фаза отменяема; после ответа провайдера с новым refresh token сохранение
  `K_new` и переключение ссылки переходят в неотменяемую фазу (отдельная задача
  сохранения с владением `account_op`; отмена UI-запроса не уничтожает уже
  полученный токен); таблица восстановления §12 дополнена строками отмены;
  при полном завершении процесса до сохранения `K_new` действует сценарий v0.6
  (действительность `K_old` неизвестна, возможен `reauth_required`); §14
  согласован с неотменяемой фазой;
- §4.1: сняты пометки `[проверить]` у классов scope (`gmail.send` — Sensitive,
  `gmail.modify` и `mail.google.com` — Restricted, `gmail.labels` —
  Non-sensitive; классы не менялись); классификация scope убрана из
  блокирующего вопроса §21; открытыми остаются только требования Google к
  конкретному приложению;
- §11.1.1/§11.2: однозначный алгоритм конфликта одной пары
  `(messageId, labelId)` в `labelsAdded` и `labelsRemoved` одного record —
  повторный `messages.get` заменяет полный локальный набор меток (флаги — из
  системных меток ответа); `404` — письма уже нет (удалить/игнорировать);
  `429`/`5xx`/сеть — операция прекращается без продвижения cursor;
- §15: CHECK-ограничения миграции `0012` приведены к полной матрице сочетаний
  `kind` × `auth_kind` × `oauth_provider`: для OAuth `google` ⇔ `gmail`,
  `microsoft` ⇔ `imap`; `password` — все `oauth_*` IS NULL; `oauth2` —
  обязательные поля OAuth NOT NULL, `oauth_tenant_id` nullable;
- §15.1/§21: окно аварии Blob GC (`purge_orphan` удаляет файл внутри
  SQLite-транзакции до коммита) явно вынесено в блокирующее условие перед
  включением финальной очистки поколений и связанного GC;
- ADR 0003 не менялся (статус «предложено»); ранее исправленные положения
  v0.6 сохранены.

Изменения 0.6 (документационная корректировка, без изменений кода; HEAD
`e2cbfb50346c82750c9404b1b4e5c8b62399a7d1`, рабочее дерево изменено только в
`docs/`):
- §12/§14: единая модель блокировок для refresh, удаления аккаунта, повторной
  авторизации, ротации refresh token и очистки сирот — per-account operation
  mutex с удерживанием на весь refresh (включая сеть) + общий lifecycle lock,
  строгий порядок захвата; проверка существования аккаунта после сети и
  условный SQL `UPDATE` (CAS) исключают запись секрета для удалённого аккаунта и
  возврат access token после удаления; описаны отмена, deadlock и
  мультиресурсность Microsoft;
- §12: разделены состояние, известное локальной БД, и фактическое состояние
  refresh token у провайдера; добавлен сценарий «провайдер выдал новый refresh
  token, приложение завершилось до записи `K_new`»: действительность старого
  токена неизвестна, возможен `invalid_grant` и повторная авторизация;
- §11.1.3: атомарный переход `history_catchup → full_download` по History 404 —
  новый `H0` через `profile.get`, затем одна транзакция (новая генерация `G+1`,
  новый `H0`, состояние); при ошибке `profile.get` состояние/`H0`/генерация не
  меняются; два Full Sync одного аккаунта исключены;
- §11.1.1/§11.2: подтверждённый финальный `historyId` (последний ответ без
  `nextPageToken`) и финальная транзакция (данные, сверка, курсор, снятие
  состояния); уточнены сериализация `historyTypes` и детерминированный порядок
  применения событий одного History record;
- §15.1: инвариант Blob GC — blob нельзя удалять при любой существующей ссылке
  (`messages.blob_sha256`, `attachments.blob_sha256`, `draft_attachments.blob_sha256`,
  `outbox.raw_sha256`), стратегия «сначала SQL-ссылка, потом файл», сценарии
  сбоев и тесты;
- §15/§14: проверка совместимости `accounts.secret_ref`-заглушки с существующим
  кодом — все текущие читатели `secret_ref` предполагают пароль и не проверяют
  `auth_kind`; совместимость не доказана и вынесена в блокирующее условие;
- §14: согласование lifecycle lock с per-account mutex для создания, удаления,
  записи/удаления секретов, ротации и reconciliation; сценарии создания и
  удаления при аварии между SQLite и Credential Manager;
- §4.1/§4.2: `gmail.send` — Sensitive, `gmail.modify` и `mail.google.com` —
  Restricted, `gmail.labels` — Non-sensitive и избыточен при `gmail.modify`;
  требования Google (consent screen, Testing, verification, security
  assessment) оставлены открытыми вопросами для конкретного приложения.

Изменения 0.5 (документационная ревизия, без изменений кода):
- §11.1: Full Sync использует поколение синхронизации (`accounts.gmail_sync_gen`,
  `messages.gmail_sync_gen` — проект миграции `0012`); финальная сверка после
  catch-up транзакционно удаляет локальные письма, не подтверждённые текущим
  поколением; до неё данные предыдущего поколения остаются доступны;
- §11.1/§11.1.1: единственный кандидат в финальный курсор — `historyId` ответа
  `history.list` финальной страницы; семантика не проверена (сеть недоступна);
  fallback «снять `gmail_sync_state` при отсутствии `historyId`» **удалён**:
  без подтверждённого финального курсора курсор не продвигается, состояние
  `history_catchup` сохраняется, вопрос блокирующий;
- §11.1.2: матрица аварийных завершений A–H и явные условия перехода
  `history_catchup → NULL` (только вместе с финальной сверкой и курсором в одной
  транзакции);
- §12/§14: ротация refresh token — вариант A: новый секрет под новым уникальным
  ключом `rustmail-oauth:{id}:v{n}`, активная ссылка `accounts.oauth_secret_ref`
  переключается одной SQLite-транзакцией, старый секрет удаляется только после
  переключения (при сбое удаляется reconciler);
- §14: общая блокировка жизненного цикла секретов (создание, удаление, ротация,
  сверка) устраняет гонку reconciler с созданием аккаунта; семейство
  `rustmail-smtp:{id}` считается живым только при `auth_kind = 'password'` и
  точном совпадении `smtp_secret_ref`;
- §4.1/§4.2: `gmail.labels` — **Non-sensitive**; классификация scope отделена от
  требований к публикации и верификации приложения;
- §15: целевая схема дополнена полями поколения и ссылки на активный
  OAuth-секрет.
Статус ADR 0003 не менялся («предложено»).

Изменения 0.4 (документационный этап, без изменений кода):
- §11.1/§11.2: основной курсор `accounts.gmail_history_id` не продвигается до
  обработки всех страниц `history.list`; пагинация повторяется с исходного
  курсора (без сохранения `pageToken`), изменения идемпотентны; финальная
  страница и новый курсор — в одной транзакции;
- §11.1: незавершённый Full Sync восстанавливается по явному состоянию
  `gmail_sync_state`; первоначальный `messages.list` после перезапуска
  начинается заново с первой страницы (идемпотентный upsert), baseline
  `historyId` не меняется;
- §4.1/§4.2: `gmail.send` — **Sensitive**, `gmail.modify` и `mail.google.com` —
  Restricted; требования верификации описаны без универсального вывода;
- §14: reconciler явно разделяет семейства `rustmail:`, `rustmail-smtp:`,
  `rustmail-oauth:` и правила их сопоставления с SQLite.

Изменения 0.3 (документационный этап, без изменений кода):
- выбор OAuth-библиотеки вынесен в ADR 0003 (`docs/adr/0003-oauth2-library-choice.md`,
  статус «предложено»); §2 приведён в соответствие с ним;
- Gmail Full Sync (§11.1) однозначно закрепляет исходный `historyId` из
  `users.getProfile` до загрузки и catch-up через `history.list` после неё; курсор
  не берётся из отдельного письма и не подменяется вторым `profile.get`;
- Microsoft tenant context (§10): разделены идентичность, адрес, tenant и провайдер;
  tenant ID — необязательное (nullable) поле до подтверждения источника;
- Microsoft redirect `localhost` (§5.3): разобраны IPv4/IPv6 loopback и дан план
  проверки на Windows; вопрос остаётся блокирующим;
- уточнены условия 7-дневного срока refresh token Google Testing (§4.2) и
  согласованность scopes/callback/TokenManager (§4.1, §11, §12, §14, §17).

Документ уточняет и исправляет проект OAuth 2.0 по итогам ревью. Код, конфигурация,
миграции, IPC и UI на этом этапе не менялись; опора — фактический код на `e2cbfb5`
и миграции `0001`–`0011`.

> **Ограничение проверки источников.** В этой среде `curl` до `learn.microsoft.com`,
> `developers.google.com`, `rfc-editor.org`, `crates.io` получает код 000
> (локального Cargo-кэша с `oauth2` нет). 20.12.2026 через Node `fetch`
> открылись только официальные страницы Google `users.messages.get`,
> `users.history.list` и `guides/sync`; остальные официальные страницы в этой
> среде не открывались. Ссылки стоят рядом с утверждениями;
> всё, что не удалось подтвердить кодом или текстом, помечено **[проверить]** и
> вынесено в §21. Утверждения без пометки — либо факты кода RustMail, либо
> устоявшиеся требования RFC/провайдеров, которые всё равно нужно сверить до
> реализации.

Обозначения: **Есть** — уже реализовано в RustMail. **Проект** — решение этого
документа, реализации нет. **Открыто** — не подтверждено, блокирует или требует
решения до реализации.

## 0. Границы и фактическая опора

**Есть в RustMail (проверено по коду):**

- `accounts` (`0001_init.sql:3-24`, `0007_smtp_settings.sql`): `kind IN ('imap','gmail')`,
  `auth_kind IN ('password','oauth2')`, `CHECK (kind <> 'gmail' OR auth_kind = 'oauth2')`,
  `email UNIQUE`, `secret_ref`, `smtp_username`, `smtp_secret_ref`, `smtp_auth`
  (`NULL` или `'password'`), `gmail_history_id`, `gmail_history_synced_at`,
  `gmail_full_sync_at`. В v0.13 добавлены `0013_oauth_accounts.sql`
  (`oauth_provider`, `oauth_subject`, `oauth_secret_ref`, `oauth_secret_version`,
  `oauth_status`) и `0014_oauth_secret_deletions.sql` (очередь удаления
  OAuth-секретов).
- Сообщения: `messages` (`remote_id` — Gmail message.id, `rfc_message_id`, `thread_key`,
  `flags`, `blob_sha256`, уникальный индекс `ux_messages_gmail(account_id, remote_id)`);
  `message_labels` (N:N письмо ↔ `mailboxes`, у Gmail — метки); `mailboxes.role IN
  ('inbox','sent','drafts','trash','spam','archive','all','custom')` (`0002`).
- `SecretStore` (`ports/secrets.rs`): боевой `WindowsSecretStore` — `CredWriteW`/
  `CredReadW`/`CredDeleteW` (`adapters/secrets.rs`), ограничение размера записи
  `MAX_BLOB = 5 * 512`; тестовый — в памяти. Ключи: `rustmail:<id>` и
  `rustmail-smtp:<id>` (`services/accounts.rs:226`, `:97`).
- Синхронизация/IDLE читают пароль из `secret_ref` и строят `ImapCredentials {username,
  password}` (`services/sync.rs:144-147`, `services/idle_watcher.rs`); ветвления по
  `kind` нет.
- IMAP-клиент: `LOGIN`; `AUTHENTICATE XOAUTH2` не реализован (`docs/adr/0002`).
- SMTP: `lettre 0.11.26`, `Credentials::new` → PLAIN/LOGIN (`adapters/smtp.rs:40`),
  `build_mime` собирает RFC 5322/MIME из `OutboundMail`; при `DeliveryOutcome::
  Indeterminate` сервис возвращает `SendReport::Indeterminate { message_id, detail }`
  и не повторяет отправку (`services/mail_send.rs:4-5, 306-315`).
- Внешние ссылки открываются через `ShellExecuteW` (`commands/link.rs`).
- Ошибки IPC `{ code, message }` (`commands/error.rs`), ядро — `CoreError` (`error.rs`).
- Зависимости: `oauth2`, `jsonwebtoken`, `openidconnect` в `Cargo.toml`/`Cargo.lock`
  отсутствуют. В `Cargo.lock` есть `ring 0.17.14` (транзитивно через `rustls`;
  прямой — только dev-зависимость), `sha2 0.11.3`, `base64`, `url`. Прямой
  `tokio` — `rt, sync, time, macros`; `net` — только в dev-зависимостях.
- ADR `docs/adr/0002` не отклонял `oauth2` по существу и не запрещает его: он
  фиксирует, что `oauth2` нет в коде, что мотивация отказа документально не
  установлена, и требует для OAuth отдельного ADR. Такой ADR принят 20.12.2026 —
  `docs/adr/0003-oauth2-library-choice.md`, статус **«принято»** (Accepted):
  выбрана библиотека `oauth2` 5.0.0, самописная реализация PKCE и
  OAuth-протокола не допускается.
- `Cargo.toml`/`Cargo.lock` на `e2cbfb5` не содержат `oauth2`, `openidconnect`,
  `jsonwebtoken`: библиотека выбрана, но **ещё не подключена** — crates.io
  недоступен для `cargo` в текущей среде, `oauth2` нет в локальном кэше.
  Реализация заблокирована получением зависимости; MSRV, features и API
  `oauth2` остаются **[проверить]** (ADR 0003, §2).

## 1. Общая OAuth-инфраструктура

Слои проекта — `domain` → `ports` → `services` → `adapters`.

**Проект.** Размещение:

```
crates/rustmail-core/src/
  domain/oauth.rs            # OAuthProviderId, OAuthStatus, SecretRef, типы токенов
  ports/oauth.rs             # OAuthProvider (SPI), BrowserLauncher
  services/oauth/
    mod.rs
    flow.rs                  # запуск, ожидание callback, обмен, создание аккаунта
    token_manager.rs         # кэш access по (account_id, resource), refresh, persist
    account_authenticator.rs # выдача учётных данных транспортам
  adapters/oauth/
    loopback.rs              # локальный listener callback
    google.rs                # GoogleProvider
    microsoft.rs             # MicrosoftProvider
    (OAuth HTTP-обмен — через выбранную библиотеку, см. §2)
crates/rustmail-app/src/
  commands/oauth.rs          # IPC
  browser.rs                 # BrowserLauncher через ShellExecuteW
```

Провайдерская специфика (URL, scopes, разбор ошибок, идентификация) — только в
`google.rs` и `microsoft.rs`; общий поток о провайдерах не знает.

```rust
pub enum OAuthProviderId { Google, Microsoft }
pub enum OAuthStatus { Active, ReauthRequired }
pub enum OAuthResource { OutlookExchange, Graph } // у Google ресурс один

pub struct SecretRef(String); // без Serialize/Display; Debug без значения
impl SecretRef {
    pub fn password(account_id: &str) -> Self;       // "rustmail:{id}"       — Есть
    pub fn smtp_password(account_id: &str) -> Self;  // "rustmail-smtp:{id}"  — Есть
    pub fn oauth_refresh(account_id: &str, version: u32) -> Self; // "rustmail-oauth:{id}:v{n}" — Проект; активный ключ читается из accounts.oauth_secret_ref (§12)
}
```

Обёртки `AccessToken`, `RefreshToken`, `AuthorizationCode`, `CodeVerifier`,
`RawIdToken` — приватное поле, `Debug` = `<redacted>`, без `Serialize`/`Display`.

```rust
#[async_trait]
pub trait OAuthProvider: Send + Sync {
    fn id(&self) -> OAuthProviderId;
    fn resources(&self) -> &'static [OAuthResource];
    fn build_authorize_url(&self, req: &AuthorizeRequest) -> CoreResult<Url>;
    // обмен кода — строго для одного ресурса (см. §7)
    async fn exchange_code(&self, code: &AuthorizationCode, pkce: &PkcePair,
                           redirect_uri: &str) -> Result<TokenGrant, OAuthError>;
    async fn refresh(&self, resource: OAuthResource, refresh: &RefreshToken)
        -> Result<TokenGrant, OAuthError>;
    async fn identify(&self, ..) -> Result<AccountIdentity, OAuthError>;
    async fn revoke(&self, refresh: &RefreshToken) -> Result<RevokeOutcome, OAuthError>;
    fn refresh_token_rotates(&self) -> bool;
}
```

Конкретные сигнатуры зависят от выбранной библиотеки (§2); важно разделение: общий
поток, SPI провайдера, выдача токенов транспортам.

`AccountAuthenticator` — единственная точка получения учётных данных транспортами:

```rust
pub enum SmtpAuth { Password(String), OAuthBearer(AccessToken) }
pub trait AccountAuthenticator: Send + Sync {
    async fn imap_credentials(&self, account: &AccountRecord) -> CoreResult<ImapAuth>;
    async fn smtp_credentials(&self, account: &AccountRecord) -> CoreResult<SmtpAuth>;
}
```

Для `auth_kind = password` возвращает пароль из `secret_ref`/`smtp_secret_ref` как
сейчас; для `oauth2` — свежий access token из `TokenManager` (§12). Транспорты
`secret_ref` напрямую не читают.

## 2. OAuth-библиотека (решение принято в ADR 0003: `oauth2` 5.0.0)

**Отменяется** собственное решение из версии 0.1: PKCE через `sha2`/`base64`/
`getrandom`, собственный JWT/JWKS-модуль на `ring`, собственная логика OAuth. Требование
проекта: не писать собственную реализацию PKCE, криптографии, JWT-парсера и
OAuth-протокола.

**Где зафиксировано решение.** Сравнение вариантов и решение —
`docs/adr/0003-oauth2-library-choice.md` (статус **«принято»** (Accepted),
20.12.2026: выбран Вариант A, `oauth2` версии 5.0.0). ADR 0002 не запрещает
`oauth2`: он лишь фиксирует отсутствие крейта в коде, отсутствие документальной
мотивации отказа и требование оформить OAuth отдельным ADR. Библиотека
**подключена** (этап 0.64, 20.12.2026): `oauth2 = { version = "=5.0.0",
default-features = false }` в `crates/rustmail-core/Cargo.toml`, запись в
`Cargo.lock` с checksum `51e219e79014df21a225b1860a479e2dcd7cbd9130f4defd4bd0e191ea31d67d`;
код OAuth поверх неё ещё не написан.

- **Вариант A (принят):** `oauth2` 5.0.0 для протокольной логики (authorization URL,
  PKCE S256, `state`, обмен кода, refresh, разбор token response и ошибок
  `error`/`error_description`), сетевой транспорт — RustMail. Предстоит проверить,
  можно ли отключить feature `reqwest` и реализовать публичный HTTP-трейт
  библиотеки поверх `rustls` + `webpki-roots`; тогда библиотека не тянет `reqwest`.
  Если трейт не подходит — самописная реализация протокола не допускается;
  отдельно согласуется прямая зависимость `reqwest` (через `oauth2` feature) или
  другая проверенная библиотека.
- **Вариант B (отклонён):** собственная протокольная логика поверх
  расширенного `adapters/https.rs` — выше риск ошибок в PKCE/`state`/разборе
  ответов и стоимость сопровождения. Самописная реализация PKCE и
  OAuth-протокола не допускается.
- `openidconnect` поверх `oauth2` — только если когда-либо понадобится ID token;
  сейчас не требуется (§10). Если для ID token понадобится проверка подписи —
  только проверенная библиотека, отдельным решением; собственный JWT-парсер
  запрещён.

**Подключение зависимости (выполнено 20.12.2026, этап 0.64).** В текущей среде
`cargo` (и `curl.exe`, `git`) не может завершить TLS-рукопожатие: schannel
возвращает `SEC_E_NO_CREDENTIALS` (`AcquireCredentialsHandle failed`), при этом
Node `fetch` (OpenSSL) к crates.io работает. Поэтому архив `oauth2` 5.0.0
получен через Node из официального `https://static.crates.io/crates/oauth2/oauth2-5.0.0.crate`,
SHA-256 архива (`51e219e79014df21a225b1860a479e2dcd7cbd9130f4defd4bd0e191ea31d67d`)
сверен с checksum официального sparse-индекса `index.crates.io/oa/ut/oauth2` и
API crates.io; архив размещён в стандартном кэше Cargo
(`~/.cargo/registry/cache/index.crates.io-1949cf8c6b5b557f/oauth2-5.0.0.crate`),
запись кэша sparse-индекса — из официального ответа `index.crates.io`.
`Cargo.lock` обновлён штатным Cargo (`--offline`), все транзитивные зависимости
(`rand` 0.8.6, `sha2` 0.10.8, `serde_path_to_error` 0.1.16 и др.) уже были в
локальном кэше. TLS-проверка не отключалась, зеркала и ручная правка checksum
не использовались. На обычной машине с рабочим сетевым Cargo этап не требует
vendor-конфигурации: зависимость разрешается из стандартного crates.io.

Проверено по исходникам `oauth2` 5.0.0: MSRV 1.65 (≤ 1.85 проекта); лицензия
MIT OR Apache-2.0; PKCE S256 — `PkceCodeChallenge::new_random_sha256`
(feature `pkce-plain` не нужна); произвольные эндпоинты —
`set_auth_uri`/`set_token_uri`/`set_redirect_uri`; публичные трейты
`SyncHttpClient`/`AsyncHttpClient` в `src/endpoint.rs`, не зависящие от
feature HTTP-бэкенда; разбор `error`/`error_description` —
`StandardErrorResponse`. Default features библиотеки (`reqwest`, `rustls-tls`)
отключены: `default-features = false`, поэтому `oauth2` не тянет `reqwest`
(в `reqwest` 0.12, отличный от транзитивного `reqwest` 0.13.5 через Tauri).
Используемый транспорт — `AsyncHttpClient` поверх собственного HTTPS-адаптера
RustMail.

Критерии, которым должна удовлетворять `oauth2` 5.0.0: Authorization Code +
PKCE S256; public/desktop client без обязательного client secret; произвольные
authorize/token/revoke/userinfo URL; библиотека не навязывает встроенный браузер;
refresh token и разбор `error`/`error_description`; активное сопровождение;
MSRV ≤ 1.85; совместимость с `rustls`/`webpki-roots`.

Сетевой стек проекта уже есть: `rustls` + `webpki-roots` используются в
`adapters/https.rs` и `services/images.rs`. Для Варианта A это транспорт,
подставляемый в трейт библиотеки, а не замена OAuth-протокола. Любая
собственная реализация PKCE/обмена/подписи в коде не допускается.

## 3. Общий поток Authorization Code + PKCE

**Проект** (RFC 8252, RFC 7636):

- Authorization Code + PKCE S256; PKCE обязателен, реализуется библиотекой.
- Авторизация — только в системном браузере (`ShellExecuteW`); встроенный WebView
  не используется (RFC 8252 §8.12; Google блокирует embedded user-agent
  **[проверить]**).
- `state` — случайное значение из CSPRNG библиотеки/ОС, одноразовое, живёт только в
  памяти текущей попытки; сравнение за постоянное время.
- Loopback callback (§5), один listener на одну попытку, таймаут 5 минут, отмена
  пользователем закрывает listener.
- Обмен кода: после получения callback listener закрывается; код одноразовый.
- Credentials OAuth-клиента: `client_id` и `client_secret` Google Desktop-клиента
  задаются только при сборке (`RUSTMAIL_GOOGLE_CLIENT_ID`,
  `RUSTMAIL_GOOGLE_CLIENT_SECRET`, см. §4 и §18); `client_secret` передаётся лишь
  в теле token request (`AuthType::RequestBody`). Оба значения не хранятся в
  исходниках, SQLite settings, UI, Credential Manager и журналах и не возвращаются
  во frontend. `client_id` — публичный идентификатор; `client_secret` в
  Desktop-бинарнике извлекаем и защищённым секретом не является (RFC 8252 §8.5).
  Старый ключ `oauth.google.client_id` в существующей базе пользователя
  игнорируется и не удаляется.

## 4. Google Provider

Эндпоинты (v2): authorize `https://accounts.google.com/o/oauth2/v2/auth`, token
`https://oauth2.googleapis.com/token`, revoke `https://oauth2.googleapis.com/revoke`,
профиль `https://openidconnect.googleapis.com/v1/userinfo`
(https://developers.google.com/identity/protocols/oauth2/native-app).

**Проект.** Тип клиента — Desktop app (public client). Redirect — loopback IP:
`http://127.0.0.1:{port}/callback`, порт выбирается приложением; Google для
устанавливаемых приложений допускает loopback-адрес с портом
**[проверить по native-app]**. Client secret для desktop-клиента не является
защищённым секретом (RFC 8252 §8.5), но Google требует его в token request:
без него token endpoint отвечает HTTP 400 `invalid_request`
(`client_secret is missing.`, подтверждено реальным входом 21.12.2026).
Оба значения — `client_id` (`RUSTMAIL_GOOGLE_CLIENT_ID`) и `client_secret`
(`RUSTMAIL_GOOGLE_CLIENT_SECRET`) — задаются при сборке переменными окружения
(`option_env!` в `provider.rs`) и не хранятся в SQLite/UI/Credential Manager.
Отсутствие или некорректность любого из них → `oauth_not_configured` до
открытия браузера.
Токен-запрос строится `oauth2` 5.0.0 с `ClientSecret` и
`AuthType::RequestBody` (параметры `client_id` и `client_secret` в теле
form-urlencoded вместе с `grant_type`, `code`/`refresh_token`, `redirect_uri`,
`code_verifier`); HTTP Basic не используется, так как адаптер
`post_form_with_timeout` отправляет только POST формы. При отсутствии секрета
`GoogleOAuth::new` возвращает `oauth_not_configured` до открытия браузера.

Параметры authorize: `response_type=code`, `client_id`, `redirect_uri`, `scope`,
`state`, `code_challenge`, `code_challenge_method=S256`, `access_type=offline`,
`prompt=select_account consent` (`select_account` — выбор Google-аккаунта при
каждом входе, `consent` — запрос согласия для refresh token, см. ниже),
`login_hint` (если email известен).

### 4.1. Scopes и их классификация

**Фактически запрашиваемый набор с v0.14:** только OIDC scopes `openid`,
`email`, `profile` (`GOOGLE_SCOPES` в `services/oauth/provider.rs`). Gmail API
scopes, включая `gmail.modify`, на этом этапе не запрашиваются: сейчас
проверяются только аутентификация и OIDC identity. При будущей реализации
Gmail REST Sync нужный Gmail scope и повторное согласие пользователя
проектируются отдельно. Таблица ниже — классификация scope для будущих этапов.

| Scope | Назначение | Класс | Примечание |
|---|---|---|---|
| `openid` | OIDC | OpenID Connect scope | не Gmail scope |
| `email` | claim `email` в userinfo/ID token | OIDC | не Gmail scope |
| `profile` | имя и базовый профиль | OIDC | не Gmail scope |
| `https://www.googleapis.com/auth/gmail.modify` | чтение, метки, `messages.send`, `messages.trash`, `messages.modify` (включает `gmail.send`) | Gmail API, **Restricted** | основной рабочий scope |
| `https://www.googleapis.com/auth/gmail.send` | только отправка (`messages.send`) | Gmail API, **Sensitive** | отдельно не запрашивать: при `gmail.modify` право на отправку уже есть; может понадобиться только если отправка когда-либо будет вынесена в отдельное согласие **[проверить]** |
| `https://www.googleapis.com/auth/gmail.labels` | только метки | Gmail API, **Non-sensitive** | не нужен отдельно при `gmail.modify` |
| `https://mail.google.com/` | полный доступ, включая безвозвратное удаление и IMAP/SMTP XOAUTH2 | Gmail API, **Restricted** | **не запрашивать сейчас** |

(https://developers.google.com/workspace/gmail/api/auth/scopes,
https://developers.google.com/workspace/gmail/api/guides/api-specific-auth,
https://developers.google.com/identity/protocols/oauth2/scopes.)

Классификация scope (Sensitive / Restricted / Non-sensitive) во всём документе
используется в одном значении — это таблица выше, §4.2 и минимальный набор
разрешений. Классы зафиксированы в v0.7 раздельно (пометки `[проверить]` у
классов сняты) и не смешиваются с
требованиями Google к конкретному приложению:

| Scope | Класс | Отдельно при `gmail.modify` |
|---|---|---|
| `https://www.googleapis.com/auth/gmail.send` | **Sensitive** | не нужен: право `messages.send` уже входит в `gmail.modify` |
| `https://www.googleapis.com/auth/gmail.modify` | **Restricted** | основной рабочий scope |
| `https://mail.google.com/` | **Restricted** | не нужен: безвозвратное удаление и IMAP/SMTP XOAUTH2 сейчас не используются |
| `https://www.googleapis.com/auth/gmail.labels` | **Non-sensitive** | **избыточен**: метки уже доступны через `gmail.modify`; отдельно не запрашивать |

Классификация 20.12.2026 (v0.7): пометки **[проверить]** у классов scope сняты
— классы выше считаются зафиксированными: `gmail.send` — **Sensitive**,
`gmail.modify` и `https://mail.google.com/` — **Restricted**, `gmail.labels` —
**Non-sensitive**. Сеть к сайтам провайдеров в этой среде по-прежнему
недоступна (`curl` — код 000), поэтому вопросы о требованиях Google к
конкретному приложению (External/Testing, 7-дневный refresh token в Testing,
verification в зависимости от аудитории/scopes/распространения, необходимость
security assessment в выбранном сценарии использования данных) остаются
открытыми (§4.2, §21) и не смешиваются с классификацией scope. Отдельной
пометки **[проверить]** в строке `gmail.send` о возможном отдельном согласии на
отправку относится к требованиям приложения, а не к классу scope.

Исправление версии 0.1: `openid`, `email`, `profile` — identity-слоя OIDC, а не
Gmail scopes. Исправление версии 0.4: `gmail.send` — **Sensitive**, а не
Restricted; **Restricted** — `gmail.modify` и `https://mail.google.com/`.
Исправление версии 0.5: `gmail.labels` — **Non-sensitive**, а не restricted
(в v0.4 строка таблицы была ошибочной). Класс scope — свойство самого scope, а
не приложения: он влияет на требования consent screen и верификации (см. §4.2),
но не делает любое приложение с этим scope автоматически «restricted» и не
отменяет зависимость итоговых требований от конфигурации приложения (Testing /
In production, публичность, набор всех запрошенных scopes). В частности,
наличие Restricted scope не означает автоматически, что любому локальному
desktop-клиенту требуется security assessment: необходимость проверки
использования данных определяется конкретным сценарием, конфигурацией
приложения и решением Google (§4.2, §21).

Минимальный набор разрешений для рабочего режима: `openid`, `email`, `profile`,
`https://www.googleapis.com/auth/gmail.modify` (отправка уже входит в
`gmail.modify`). `gmail.send` отдельно не запрашивается; `gmail.labels`
избыточен при `gmail.modify` и отдельно не запрашивается;
`https://mail.google.com/` не запрашивается.

`gmail.modify` позволяет
читать письма и потоки, менять метки и флаги (`UNREAD`, `STARRED`, `IMPORTANT`),
перемещать в корзину/спам и обратно, отправлять (`messages.send`), но **не**
окончательно удалять: `messages.delete` (немедленное безвозвратное удаление)
требует `https://mail.google.com/`, поэтому при `gmail.modify` доступно только
перемещение в корзину (`messages.trash`). Постоянное удаление — отдельный вопрос
(§21); `mail.google.com` заранее не запрашиваем. IMAP/SMTP XOAUTH2 для Gmail не
используем (§9).

`UNREAD`, `STARRED`, `IMPORTANT`, `INBOX`, `SPAM`, `TRASH`, `SENT`, `DRAFT` в
Gmail API — **системные метки** (`labels.list`, `type = system`), а не обычные
mailboxes IMAP. `UNREAD`, `STARRED`, `IMPORTANT` — это состояния/флаги сообщения
(хранятся в `messages.flags`/локальном состоянии), а не папки; в списке папок
UI они не показываются как отдельные mailbox. Метки `messages.modify`
(`addLabelIds`/`removeLabelIds`) меняют состав меток письма; перемещение между
папками — это добавление/снятие системных меток, а не IMAP `MOVE`
**[проверить по Gmail API docs: соответствие `messages.list` с `labelIds` и
системных меток]**.

### 4.2. Ограничения Testing и refresh token

- Приложение в статусе **External / Testing** (не опубликовано) работает только
  для добавленных тестовых пользователей (лимит — по документации Google).
- **7-дневный срок refresh token** относится именно к приложениям OAuth-согласия
  в режиме External / Testing, запрашивающим не-basic scopes (Non-sensitive /
  Sensitive / Restricted, §4.1; RustMail запрашивает Restricted `gmail.modify`,
  поэтому ограничение к нему применимо): выданный им refresh token
  истекает через 7 дней (https://developers.google.com/identity/protocols/oauth2#expiration,
  https://support.google.com/cloud/answer/10311615, **[проверить]** — формулировка
  Google не открывалась). Это **не** общее свойство всех Google OAuth-приложений
  и всех refresh tokens: для опубликованного (In production / опубликованного
  приложения) ограничение Testing не действует, срок refresh token определяется
  политикой Google для такого приложения **[проверить]**. Проектировать
  бессрочную работу в Testing нельзя: после истечения пользователь увидит
  `reauth_required` и повторный вход; для стабильной работы приложение должно быть
  опубликовано (с соблюдением требований верификации для его конфигурации).
- **Верификация зависит от конфигурации, а не едина для всех приложений.**
  Требования Google определяются типом приложения (Internal/External),
  аудиторией (только тестовые пользователи или все), статусом OAuth consent
  screen (Testing / In production), набором scopes (basic / **Non-sensitive** /
  **Sensitive** / **Restricted**, §4.1) и тем, распространяется ли приложение
  публично.
  Ориентировочно: **Non-sensitive** (`gmail.labels`, не запрашивается и избыточен
  при `gmail.modify`) сам по себе верификации не требует; **Sensitive**
  (`gmail.send`, отдельно не запрашивается) — верификация при публичном
  распространении; **Restricted** (`gmail.modify`, `mail.google.com`) —
  верификация и, в зависимости от сценария использования данных, проверка
  использования (security assessment) для публичных приложений **[проверить]**.
  Итоговый класс приложения определяется самым строгим из запрошенных scopes
  (`gmail.modify` — Restricted). Приложение в Testing с тестовыми
  пользователями может работать без полной верификации, но с ограничениями
  Testing (выше). Наличие Restricted scope **не означает автоматически**, что
  любому локальному desktop-клиенту требуется security assessment: это
  отдельный вопрос, зависящий от сценария использования данных, аудитории и
  распространения приложения; окончательный ответ даёт Google Cloud Console /
  процесс верификации. Общего вывода «любому личному проекту нужна одна и та же
  процедура» нет: состав требований уточняется в Google Cloud Console при
  настройке consent screen; верификация — внешняя зависимость, вне кода.
  Открытые вопросы для конкретного приложения (не решаются в этой
  спецификации): статус OAuth consent screen; External/Testing и 7-дневное
  ограничение refresh token; точный набор требований verification в
  зависимости от аудитории, scope и распространения; необходимость security
  assessment в выбранном сценарии использования данных.
- `prompt=consent` **не гарантирует** новый refresh token. Ответ token-endpoint
  может не содержать `refresh_token` (повторный вход, уже выданное согласие,
  лимит одновременно действующих refresh tokens и т. п.). Правило: если ответ
  не содержит `refresh_token`, **действующий сохранённый refresh token не
  затирается**; новый сохраняется только если пришёл.
- **Лимиты Google** на число refresh tokens на пользователя/клиент (при
  превышении старые токены могут переставать работать) — **[проверить]** по
  документации Google; приложение не должно запрашивать новый refresh token при
  каждом входе, если действующий ещё есть.
- При первом входе, когда refresh token не пришёл вовсе, вход не считается
  пригодным для фоновой работы: либо повторный запрос с `prompt=consent`
  (без гарантии результата), либо статус без refresh token с явным сообщением
  пользователю.

## 5. Callback и redirect strategy

### 5.1. Listener (общий)

- Google: слушает только `127.0.0.1` (не `0.0.0.0`, не `::`), порт динамический
  (`bind 127.0.0.1:0`).
- Microsoft: зависит от redirect URI (§5.3). Если выбран `http://localhost:{port}/callback`,
  listener должен слушать **оба** loopback-адреса — `127.0.0.1` и `::1` — на одном
  и том же порту: Windows обычно резолвит `localhost` и в `::1`, и в `127.0.0.1`
  и часто предпочитает IPv6. Если выбран redirect с `127.0.0.1`, достаточно
  `127.0.0.1` (в этом и смысл отказа от имени `localhost`).
- Реализация: временный `std::net::TcpListener` (два listener'а для dual-stack) в
  отдельной задаче/потоке либо tokio `net` (потребует feature `net` —
  **[проверить]**, достаточно ли транзитивного включения через `lettre`; явное
  включение — правка `Cargo.toml` на этапе реализации).
- Один listener (или одна пара listener'ов) — одна попытка; после первого
  обработанного callback (успех или ошибка) приём закрывается; повторные
  соединения не обрабатываются.

### 5.2. Проверки HTTP-запроса callback

- Метод строго `GET` (иначе `405`, поток не считается завершённым).
- Путь строго `/callback` (точное равенство).
- `Host` — точное сравнение с ожидаемым значением: `127.0.0.1:{port}` для Google;
  `localhost:{port}` для Microsoft с redirect на `localhost` (браузер отправляет в
  `Host` имя из URL, а не IP, в который оно разрешилось); если когда-либо будет
  буквальный redirect `http://[::1]:{port}/callback`, ожидается `[::1]:{port}`.
  Сравнение — после приведения имени хоста к нижнему регистру, порт — точно;
  **без `starts_with`** и без сравнения подстрок.
- Query-параметры разбираются в список пар; правила:
  - успешный ответ: обязательны `code` и `state`; `error` недопустим;
  - отказ/ошибка провайдера: обязательны `error` и `state` (`state` проверяется и
    здесь); допустим `error_description`, `error_uri`; `code` недопустим;
  - дублирующиеся `code`, `state`, `error` и любые лишние неожиданные параметры —
    отклонение (`oauth_callback_invalid`);
  - `state` сравнивается с ожидаемым за постоянное время; несовпадение →
    `oauth_state_mismatch`, попытка завершается ошибкой;
  - второй `code` в той же попытке невозможен: listener одноразовый.
- Ответ браузеру — локальная HTML-страница на русском («Можно закрыть вкладку» /
  «Вход отменён») без скриптов и внешних ресурсов.

### 5.3. Redirect strategy по провайдерам

Стратегии Google и Microsoft **не унифицируются**: у провайдеров разные правила
сопоставления redirect URI, и подгонка одного под другой создаёт несовместимость.

| Провайдер | Redirect URI | Статус |
|---|---|---|
| Google | `http://127.0.0.1:{port}/callback` (loopback IP, динамический порт) | **Проект**, соответствует RFC 8252 §7.3 (native app); подтвердить по документации Google **[проверить]** |
| Microsoft | `http://localhost:{port}/callback` (loopback, динамический или фиксированный порт) | **Открыто, блокирует**: правила Entra и работа listener'а не проверены |

#### Google

Google для native/desktop приложений допускает loopback IP с динамическим портом
(порт не нужно заранее регистрировать) — `http://127.0.0.1:{port}/callback`
(https://developers.google.com/identity/protocols/oauth2/native-app, **[проверить]**).
Выбор `127.0.0.1` вместо `localhost` убирает неоднозначность IPv4/IPv6: listener
слушает один адрес.

#### Microsoft: что известно и что нет

- Документация Microsoft для desktop-приложений использует `http://localhost`
  (платформа «Mobile and desktop applications»). Для `http://localhost` port в
  зарегистрированном reply URI, по практике MSAL, подбирается динамически (любой
  порт), тогда как для IP-литерала `http://127.0.0.1:...` правила строже и
  отличаются (точный порт/не допускается как loopback для public client —
  **[проверить]** по https://learn.microsoft.com/en-us/entra/identity-platform/reply-url
  и https://learn.microsoft.com/en-us/entra/identity-platform/msal-client-applications).
- **Нельзя утверждать**, что `http://127.0.0.1:<произвольный порт>` работает в
  Entra так же, как у Google.
- Правила Entra для `localhost` и динамического порта требуют проверки на реальной
  регистрации приложения; тестовое приложение Entra на этом этапе не создавалось.

#### Microsoft: IPv4/IPv6 loopback listener

- На Windows имя `localhost` обычно присутствует в hosts как `::1` и `127.0.0.1`;
  современные браузеры (Edge/Chromium и Firefox) часто сначала пробуют `::1`
  (Happy Eyeballs может переключиться на IPv4, но при отказе `::1` это не
  гарантировано и добавляет задержку — **[проверить]** конкретное поведение).
- Если listener слушает **только `127.0.0.1`**, а браузер пошёл на `::1:port`, он
  получит отказ соединения (`ERR_CONNECTION_REFUSED` в Chrome/Edge) и callback не
  дойдёт; вход завершится по таймауту. Поэтому для redirect на `localhost`
  **нельзя** ограничиваться только `127.0.0.1`.
- Варианты (выбрать после проверки):
  1. **Dual-stack loopback** на одном порту: два listener'а — `127.0.0.1:port` и
     `[::1]:port`. При динамическом порте: первый bind на `127.0.0.1:0` получает
     порт, второй bind на `[::1]:тот же порт` (неудача — выбрать другой порт и
     повторить); гонка за порт между двумя bind'ами маловероятна, но обрабатывается.
     Redirect: `http://localhost:{port}/callback`; `Host` проверяется как
     `localhost:{port}` независимо от того, какой IP выбрал браузер.
  2. **Один выбранный адрес без неоднозначности**: redirect
     `http://127.0.0.1:{port}/callback` и listener только на `127.0.0.1` —
     допустимо **только если** регистрация Entra подтверждённо принимает такой
     URI с нужным портом (фиксированный порт или правило динамического порта).
  3. **Фиксированный порт** `http://localhost:53682/callback` (заранее
     зарегистрирован) с dual-stack listener; при занятости порта — понятная ошибка.
- Выбор варианта, при котором одно и то же правило работает для Google и
  Microsoft, не требуется.

#### Как проверить безопасно на Windows (план, не выполнен)

Сеть к документации и тестовое приложение Entra в этой среде недоступны; ниже —
конкретная проверка на этапе, когда появится доступ и тестовая регистрация
(не менять приложение — отдельный временный стенд/тест):

1. Разрешение `localhost`: в PowerShell
   `[System.Net.Dns]::GetHostAddresses('localhost')` — ожидаются `::1` и
   `127.0.0.1`; посмотреть `C:\Windows\System32\drivers\etc\hosts`.
2. Только IPv4 listener на `127.0.0.1:<port>`: открыть в Edge и Chrome
   `http://localhost:<port>/callback?probe=1` — зафиксировать, пришёл ли запрос
   (ожидание: при выборе `::1` — отказ соединения).
3. Dual-stack listener на `127.0.0.1:<port>` и `[::1]:<port>`: повторить в Edge,
   Chrome и системном браузере по умолчанию; дополнительно
   `curl.exe -4 http://localhost:<port>/callback?probe=4` и
   `curl.exe -6 http://localhost:<port>/callback?probe=6` — оба должны дойти.
4. Зарегистрировать тестовое приложение Entra (делает владелец проекта) с
   redirect `http://localhost` (Mobile and desktop applications) и проверить:
   принимается ли любой динамический порт; принимается ли `http://127.0.0.1`
   (если да — с каким портом); не требуется ли фиксированный URI.

До выполнения этой проверки redirect Microsoft — **блокирующий вопрос** (§21).
Если для Microsoft нужен заранее зарегистрированный URI или изменение
регистрации — это указывается в настройке приложения.

## 6. Microsoft account types и authority

Authority: `https://login.microsoftonline.com/common/oauth2/v2.0/authorize` и
`/token` (https://learn.microsoft.com/en-us/entra/identity-platform/v2-oauth2-auth-code-flow).

`common` само по себе не гарантирует поддержку личных и рабочих/учебных аккаунтов:
работает то, что разрешено параметром **supported account types / signInAudience**
в регистрации приложения Entra (`AzureADMyOrg`, `AzureADMultipleOrgs`,
`AzureADandPersonalMicrosoftAccount`, `PersonalMicrosoftAccount`).

**Проект.** RustMail целится в личные Microsoft accounts и рабочие/учебные Entra ID
→ регистрация должна иметь `signInAudience = AzureADandPersonalMicrosoftAccount`
(Multitenant + personal), иначе `common` вернёт ошибку для части аккаунтов. Пока
тестовая регистрация не настроена так и не проверена обоими типами аккаунтов,
поддержку всех типов не обещаем. Tenant `organizations`/`consumers` — опционально
на будущее; в §16 `tid`/tenant context и `oid` важны как идентификатор при
`AzureADMultipleOrgs`.

## 7. Microsoft: ресурсы Graph и Outlook (исправление версии 0.1)

Microsoft Graph (`https://graph.microsoft.com`) и Outlook Exchange Online
(`https://outlook.office.com`) — **разные resource servers**. Access token для
Graph не годится для IMAP/SMTP Outlook и наоборот; токен привязан к аудиенции
(`aud`).

Правила Microsoft identity platform (v2.0 endpoint):

- Authorization code одноразовый; обменять его несколько раз для разных ресурсов
  нельзя.
- В запросе authorize/token указываются scopes **одного ресурса** вместе с OIDC
  scopes (`openid`, `profile`, `offline_access`, ...). Запрашивать scopes разных
  ресурсов в одном запросе нельзя рассчитывать на токены для каждого ресурса
  одновременно (https://learn.microsoft.com/en-us/entra/identity-platform/v2-oauth2-auth-code-flow,
  **[проверить]** точную формулировку о мультиресурсных запросах).
- Refresh token не привязан жёстко к одному ресурсу: им можно получить access token
  для другого разрешённого ресурса, указав его scope при refresh
  (https://learn.microsoft.com/en-us/entra/identity-platform/refresh-tokens,
  **[проверить]** для public client и выбранных scopes).

**Проект. Получение токенов:**

1. Authorize — один раз, для ресурса **Outlook** (`outlook.office.com`):
   `https://outlook.office.com/IMAP.AccessAsUser.All`, `https://outlook.office.com/SMTP.Send`,
   `offline_access`, `openid`, `profile` (+ `email` при необходимости отображения;
   для адреса используем Graph, см. §10). Код обменивается на **Outlook access
   token** + refresh token.
2. **Graph access token** получается отдельно: либо через refresh token с scope
   `https://graph.microsoft.com/User.Read` (+ `openid profile offline_access`),
   либо отдельным интерактивным запросом только если refresh-путь не работает
   **[проверить]**. TokenManager запрашивает его лениво — только когда нужен вызов
   Graph (получение профиля, проверка после восстановления).
3. **Outlook access token** для IMAP и SMTP — один и тот же ресурс
   `outlook.office.com`; отдельные scopes (IMAP/SMTP) относятся к одному resource
   server, и один access token покрывает оба (**[проверить]**; если сервер
   потребует раздельные согласия — тот же ключ кэша, один запрос).

Кэш access token — по паре ключей `(account_id, resource)`, где `resource ∈
{OutlookExchange, Graph}` (у Google ресурс один — `GoogleApi`). Refresh token —
один на аккаунт в Credential Manager. Все обращения к refresh token аккаунта —
получение токена Outlook, получение токена Graph, ротация, повторная авторизация, удаление и
очистка секретов — сериализуются одним per-account operation mutex (§12);
single-flight по паре `(account_id, resource)` действует только внутри этой
сериализации. Несколько ресурсов Microsoft **не** дают вложенных per-account
мьютексов: оба запроса получают один и тот же мьютекс `account_op[account_id]`
последовательно. Если refresh одного ресурса вернул новый refresh token и
выполнил ротацию (§12, вариант A), второй ресурс после освобождения мьютекса
перечитывает активный `oauth_secret_ref`/`oauth_secret_version` из SQLite и
использует обновлённый секрет, а не устаревший из памяти. Другой аккаунт
блокируется только на время общей критической секции Credential Manager +
SQLite (lifecycle lock), не на время сетевого запроса.

Поведение при сбоях: ошибка получения/обновления Graph token не инвалидирует
Outlook token и не меняет состояние аккаунта; IMAP/SMTP продолжают работать.
`reauth_required` выставляется только когда refresh token отвергнут провайдером
(`invalid_grant` и т. п.), а не из-за сбоя одного ресурса.

## 8. Microsoft scopes для Outlook IMAP/SMTP

- `https://outlook.office.com/IMAP.AccessAsUser.All` — IMAP XOAUTH2.
- `https://outlook.office.com/SMTP.Send` — SMTP XOAUTH2.
- `offline_access` — refresh token.
- `openid`, `profile` — OIDC.
- `https://graph.microsoft.com/User.Read` — запрашивается только для Graph-токена
  (§7, §10).

(https://learn.microsoft.com/en-us/exchange/clients-and-mobile-in-exchange-online/outlook-on-the-web/oauth2-authentication,
https://learn.microsoft.com/en-us/exchange/clients-and-mobile-in-exchange-online/authenticate-imap-pop-smtp.)
Аудиенция access token для XOAUTH2 — `https://outlook.office.com/` **[проверить]**.
Согласие `IMAP.AccessAsUser.All`/`SMTP.Send` пользовательское, но администратор
tenant может запретить его — тогда нужен admin consent (§13, §15).

Пресеты: IMAP `outlook.office365.com:993` (TLS); SMTP `smtp-mail.outlook.com:587`
(STARTTLS) для personal и `smtp.office365.com:587` для work/school
**[проверить]** по документации Exchange.

## 9. XOAUTH2 в IMAP и SMTP

**Проект.** Строка SASL XOAUTH2: `base64("user=" + username + "\x01auth=Bearer " +
access_token + "\x01\x01")` (https://developers.google.com/workspace/gmail/imap/xoauth2-protocol
— RFC-подобное описание протокола применимо и к Outlook).

- IMAP (`adapters/imap/proto.rs`): `AUTHENTICATE XOAUTH2 <initial-response>` при
  `SASL-IR`, иначе двухшагово. При ошибке сервер шлёт `+ <base64>` с JSON-ошибкой:
  клиент отправляет пустую строку и получает `NO`. Токен берётся из
  `AccountAuthenticator::imap_credentials`, не из `secret_ref`.
- SMTP (`adapters/smtp.rs`): lettre поддерживает `Mechanism::Xoauth2`
  (`lettre-0.11.26/src/transport/smtp/authentication.rs`); для OAuth список
  механизмов ограничить `[Mechanism::Xoauth2]`, аутентификационная строка передаётся
  через `Credentials::new(username, access_token)` (lettre кодирует её по XOAUTH2
  **[проверить]** в `authentication.rs`). Для парольных аккаунтов — прежний выбор
  PLAIN/LOGIN без изменений.
- Access token не попадает в логи, `Debug`, тексты ошибок пользователю, IPC-ответы,
  SQLite и диагностические дампы; в `CoreError::Authentication` — только сообщение
  без токена.
- Повтор при отказе аутентификации: однократно инвалидировать кэш access token,
  обновить и повторить подключение. Это **повторная авторизация сессии**, а не
  повторная отправка письма: она допустима только при однозначном отказе
  аутентификации до передачи DATA (401/535/AUTHENTICATE NO). После начала
  передачи письма действуют правила §11.5.

## 10. Идентификация пользователя, tenant context и ID token

**Исправление версии 0.1:** собственный `jwt.rs` и проверка подписи через `ring`
**исключаются**. ID token не используется как граница безопасности и не является
источником полномочий на доступ к ящику; публичным/native приложениям Microsoft не
следует строить на ID token собственную модель авторизации
(https://learn.microsoft.com/en-us/entra/identity-platform/id-token-claims-reference,
**[проверить]**). Для Microsoft в authorize не запрашиваем `openid` ради ID token —
только как обязательный OIDC scope при необходимости; claims ID token не
разбираются. Собственный разбор JWT (включая «просто прочитать claim из access
token») запрещён — см. ниже о tenant ID.

### 10.1. Четыре разных понятия

| Понятие | Где хранится | Microsoft | Google | Свойства |
|---|---|---|---|---|
| Стабильный идентификатор пользователя | `accounts.oauth_subject` | Graph `/me` → `id` | userinfo → `sub` | Не меняется при смене почты/UPN; ключ сопоставления аккаунта у провайдера |
| Адрес почтового ящика | `accounts.email` | `mail` → fallback `userPrincipalName` → ручной ввод | `email` (при `email_verified = true`) | Может меняться/быть алиасом; **не** идентификатор аккаунта |
| Tenant context | `accounts.oauth_tenant_id` (nullable) | `tid` организации Entra (work/school); consumer tenant для personal — **[проверить]** | не применимо (NULL) | Необязателен; **не** условие создания аккаунта и не используется для авторизации |
| Провайдер / идентичность | `accounts.oauth_provider` | `'microsoft'` | `'google'` | Вместе с `oauth_subject` задаёт провайдерскую идентичность |

Следствия:

- Повторный вход сопоставляется по `(oauth_provider, oauth_subject)`, а не по
  email: смена адреса у провайдера обновляет `accounts.email`, но не создаёт
  новый аккаунт (уникальность пары — в миграции `0012`, §15).
- `accounts.email UNIQUE` остаётся: повторное добавление того же адреса другим
  аккаунтом — ошибка «аккаунт уже добавлен».

### 10.2. Идентификация

- **Microsoft**: `GET https://graph.microsoft.com/v1.0/me` с Graph access token
  (`User.Read`; https://learn.microsoft.com/en-us/graph/api/user-get). Стабильный
  идентификатор — `id` (Graph object id; совпадение с `oid` в tenant —
  **[проверить]** по документации Graph); хранится в `oauth_subject`. `mail`
  может отсутствовать (personal), `userPrincipalName` может не совпадать с
  адресом ящика (алиасы, переименования). Fallback: `mail` → `userPrincipalName`
  → ручной ввод адреса ящика с подтверждением пользователем.
- **Google**: `GET https://openidconnect.googleapis.com/v1/userinfo` с Bearer;
  принимаем `email_verified = true`; `sub` — стабильный `oauth_subject`,
  `email` — адрес.

### 10.3. Tenant context Microsoft (источник не подтверждён — поле nullable)

Достоверный источник `tenant ID`, не требующий самодельного разбора JWT, в
текущем проекте **не определён**. Рассмотренные варианты:

- **Graph `/me`** — возвращает объект пользователя; поля tenant ID в ответе
  `user` нет **[проверить]**. `GET /organization` содержит `id` = tenant ID, но
  требует делегированного разрешения `Organization.Read.All`
  **[проверить]** — лишний scope, сейчас не запрашивается.
- **OIDC discovery** (`https://login.microsoftonline.com/{tenant}/v2.0/.well-known/openid-configuration`):
  поле `issuer` содержит tenant ID только при authority конкретного tenant; при
  authority `common` issuer шаблонный (`{tenantid}`) и фактический tenant ID не
  даёт **[проверить]**.
- **Claim `tid` в ID token** — официальный источник для проверенного ID token,
  но ID token мы не запрашиваем и не разбираем (см. выше).
- **Claim `tid` в access token** — **не используется**: без проверки,
  выполняемой проверенной библиотекой, содержимое токена не является доверенным,
  а собственный разбор JWT запрещён. Читать его «просто для отображения» тоже
  не будем.

Решение: `oauth_tenant_id` — **nullable/необязательное** поле
(`oauth_tenant_id TEXT NULL`). Оно не участвует в создании аккаунта, в выборе
authority, endpoints или прав доступа; personal-аккаунты Microsoft его не имеют.
Заполнять поле (или нет) — только после подтверждения источника; кандидат на
будущее — Graph `/organization` с осознанным добавлением `Organization.Read.All`
или проверка ID token через проверенную библиотеку (`openidconnect`) отдельным
решением. В `CHECK` (§15) `oauth_tenant_id` не обязателен.

Если позже понадобится проверка ID token (например, для корпоративных сценариев) —
только через проверенную библиотеку (`openidconnect`), отдельным архитектурным
решением; самописной проверки и самописного JWT-парсера нет.

## 11. Gmail REST API: синхронизация, метки, отправка

### 11.1. Полная синхронизация (Gmail History API)

Курсор Gmail — **только** `historyId`, полученный от Gmail API. Его нельзя брать
из произвольного письма (`messages.get` в том числе) и нельзя подменять
результатом второго `profile.get` после загрузки: такой курсор не гарантирует,
что изменения между стартом загрузки и концом будут доставлены `history.list`.

**Состояние синхронизации Gmail (проект, миграция `0012`, не создаётся сейчас):**
Примечание о нумерации: `0012_blob_gc.sql` уже занята Blob GC, поэтому при
реализации Gmail-схема и `message_label_uncertainty` (§11.1.1) получают
следующий свободный номер (`0013` и далее); здесь `0012` — историческое
проектное имя.

- `accounts.gmail_history_id` — **зафиксированный (committed) курсор**: все
  изменения с `historyId <= этого значения` полностью применены. Только это
  значение передаётся в `history.list(startHistoryId=...)` при следующей
  синхронизации.
- `accounts.gmail_sync_state TEXT NULL CHECK (gmail_sync_state IN
  ('full_download','history_catchup'))` — фаза незавершённого Full Sync;
  `NULL` — синхронизация в обычном (инкрементальном) режиме. Пока состояние не
  `NULL`, в `gmail_history_id` хранится **базовый** `historyId` полного прохода
  (шаг 1), а не новое значение.
- `accounts.gmail_sync_gen INTEGER NULL` — **поколение синхронизации**: номер
  последнего начатого Full Sync данного аккаунта (NULL — Full Sync ещё не
  запускался). При каждом новом Full Sync (первом, по `404`, по ручному запросу)
  поколение увеличивается на 1: `G = COALESCE(gmail_sync_gen, 0) + 1`, и
  записывается вместе с `gmail_sync_state = 'full_download'` и H0 в одной
  транзакции. После завершения Full Sync значение G остаётся как счётчик
  последнего использованного поколения. Неуникальность между аккаунтами не
  важна: письма и аккаунт сопоставляются по `account_id`.
- `messages.gmail_sync_gen INTEGER NULL` — поколение, в котором сервер
  **подтвердил наличие** этого письма (получено `messages.get` в ходе
  `messages.list` или `messagesAdded` текущего поколения). У писем старых
  поколений и писем, загруженных инкрементально, значение иное или NULL; это
  нормальное состояние, а не «удалено». Столбец добавляется через
  `ALTER TABLE messages ADD COLUMN` (метаданные, без пересборки таблицы и без
  уникального индекса; частичный индекс `(account_id, gmail_sync_gen) WHERE
  gmail_sync_gen IS NOT NULL` — проект для `0012` **[проверить на плане
  запросов]**).
- **`message_label_uncertainty`** — таблица неразрешённых пар `(письмо, метка)`
  (проект; следующая свободная миграция — `0013`, `0012_blob_gc.sql` уже
  занята): `message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE
  CASCADE`, `label_id TEXT NOT NULL` (Gmail labelId, включая системные `INBOX`,
  `UNREAD`, `STARRED`, `IMPORTANT`, ...), `detected_history_id TEXT NOT NULL`,
  `reason TEXT NOT NULL CHECK (reason IN ('ambiguous_record','unknown_label'))`,
  `detected_at TEXT NOT NULL`, `PRIMARY KEY (message_id, label_id)`. Строка
  означает: «итог этой пары после обработанной истории достоверно неизвестен;
  значение в `message_labels`/`flags` для неё не является подтверждённым».
  Строка живёт до разрешающего однозначного события той же пары, удаления
  письма (каскад) или нового базового снимка Full Sync (§11.1.1). Наличие строк
  не блокирует продвижение cursor (конфликт сохранён, последующие события не
  пропускаются), но аккаунт/письмо с такими строками не показываются как
  «метки актуальны». Таблица не создаётся в этом этапе.
- **`pageToken` ни `messages.list`, ни `history.list` в SQLite не сохраняется.**
  Отдельного состояния прогресса пагинации нет: незавершённая пагинация
  повторяется с исходного курсора (или полный список — с первой страницы). Это
  исключает ситуацию «`nextPageToken` потерян, а основной курсор уже продвинут».
- **Поколение нужно, чтобы устаревшие письма удалялись только в конце.** Во
  время загрузки локальные данные предыдущего поколения не скрываются и не
  удаляются; письмо, удалённое на сервере, исчезает из RustMail в финальной
  транзакции (или раньше по `messagesDeleted` из catch-up). Синхронизации
  одного аккаунта (Full Sync, инкрементальная, ручная) сериализуются общим
  координатором (`sync_coordinator.rs`); пока `gmail_sync_state IS NOT NULL`,
  инкрементальная синхронизация и второй Full Sync этого аккаунта не
  запускаются.

Последовательность Full Sync строго такова:

1. **Точка отсчёта — до загрузки.** Новый Full Sync с шага 1 выполняется только
   при `gmail_sync_state IS NULL` (первый запуск, ручной запрос). Единственный
   штатный путь начала Full Sync из состояния `'history_catchup'` — атомарный
   переход по `HTTP 404` в `history.list` (§11.1.3), который также завершается
   состоянием `full_download` и новым поколением. В обоих случаях:
   `GET users/me/profile` (`profile.get`) → исходный `historyId` (**базовый
   курсор H0**) и `emailAddress`
   (https://developers.google.com/workspace/gmail/api/reference/rest/v1/users/getProfile).
   В одной SQLite-транзакции: `gmail_history_id = H0`,
   `gmail_sync_state = 'full_download'`,
   `gmail_sync_gen = COALESCE(gmail_sync_gen, 0) + 1` (новое поколение **G**).
   Если `profile.get` завершился ошибкой, никакие поля не меняются. С этого
   момента после аварийного завершения незавершённый Full Sync однозначно
   обнаруживается по `gmail_sync_state IS NOT NULL`, а поколение — по
   `gmail_sync_gen`. Прежние поколения писем (`messages.gmail_sync_gen <> G`
   или NULL) не изменяются и остаются видимыми.
2. `labels.list` → метки (`id`, `name`, `type`, `labelListVisibility`, ...).
3. **Первоначальный список и загрузка писем.** `messages.list` без `labelIds`
   (все письма) с `includeSpamTrash=true`, `maxResults=500`, `pageToken`
   (https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.messages/list,
   **[проверить]**). Без `includeSpamTrash=true` Gmail не возвращает SPAM и TRASH —
   поэтому этот флаг обязателен для полного прохода. Каждое письмо —
   `messages.get?format=full` (без `raw`; `metadataHeaders` по необходимости),
   вложения — `attachments.get` по требованию/в фоне; запись в существующие
   таблицы: `messages` (`remote_id` = message.id, `rfc_message_id` из заголовка
   `Message-ID`, `thread_key` = threadId), `message_labels`, `mailboxes`,
   `message_bodies` (после санитизации), `attachments`. В той же SQLite-записи
   (транзакции на письмо или батч upsert, но не позже ответа на запрос) письму
   выставляется `messages.gmail_sync_gen = G`. Снимок `messages.get` задаёт
   **базовые метки** письма в этой точке; строки `message_label_uncertainty`
   этого письма, накопленные до нового базового снимка, удаляются (последующий
   catch-up может создать их заново) — §11.1.1, правило 4. Снимок не
   применяется поверх событий журнала: журнал `(H0, C_final]` применяется
   после него в порядке `historyId`.
   - **`messages.get` → HTTP 404** (письмо удалено с сервера после того, как
     попало в `messages.list`, или навсегда удалено и не успело загрузиться):
     письмо пропускается **без ошибки и без пометки G**. Это штатная ситуация,
     а не сбой синхронизации. Если строка уже была в `messages` (из прежнего
     поколения или частичной загрузки) — её судьбу решит финальная сверка
     (если письмо не подтвердится заново) или `messagesDeleted` из catch-up.
     Если же строка была создана в этом же проходе и `get` не удался — строки с
     `gmail_sync_gen = G` нет.
   - **Прочие ошибки** (`429`, `5xx`, сеть, таймаут) — это сбой, а не удаление:
     пагинация не считается завершённой, письмо не пропускается молча; повтор
     запроса с backoff/`Retry-After` (или повтор всего `messages.list` с первой
     страницы при перезапуске, §11.1.2).
   Курсор во время этой фазы **остаётся H0**; `historyId` отдельного письма
   (`messages.get`) глобальным курсором не является, **не** используется и
   **не** записывается в `accounts.gmail_history_id`. Во время фазы ничего не
   удаляется: письма прежнего поколения и уже подтянутые письма доступны
   пользователю.
4. **Переход к catch-up.** Только после того как `messages.list` вернул **все**
   страницы (нет `nextPageToken`), одной SQLite-транзакцией:
   `gmail_sync_state = 'history_catchup'` (курсор по-прежнему H0, поколение G
   не меняется).
5. **Catch-up изменений за время загрузки.** `history.list(startHistoryId = H0)`
   по правилам пагинации §11.1.1, чтобы получить изменения (`messagesAdded`,
   `messagesDeleted`, `labelsAdded`, `labelsRemoved` и т. д.), произошедшие за
   всё время полного прохода — от H0 до последней страницы (то есть и во время
   `messages.list`, и между его завершением и catch-up). Применение с учётом
   поколения G:
   - `messagesAdded` → если письма ещё нет локально: `messages.get` + upsert и
     `gmail_sync_gen = G` (письмо подтверждено в текущем поколении; это
     касается и писем, добавленных на сервере уже после завершения
     `messages.list`). Снимок задаёт содержимое и базовые метки только в точке
     создания; если письмо уже есть локально, `messagesAdded` — no-op
     (содержимое и метки снимком не перезаписываются). Если `get` вернул `404`
     (письмо добавлено и удалено внутри окна) — удалить локальную строку, если
     она есть; не ошибка.
   - `labelsAdded`/`labelsRemoved` → применить к локальному письму как
     set/unset пары `(message, label)` в хронологическом порядке записей
     (правила §11.1.1); если строка существует — выставить
     `gmail_sync_gen = G` (в этой точке истории письмо существовало на
     сервере). Неоднозначная пара (`labelsAdded` и `labelsRemoved` одной пары в
     одном record) не применяется, а записывается в
     `message_label_uncertainty`. Отсутствие локального письма — не ошибка
     (если оно добавлено после, его подтянет свой `messagesAdded`).
   - `messagesDeleted` → удалить локальную строку с этим `remote_id` **независимо
     от поколения** (удаление на сервере имеет приоритет над результатом
     первоначального `messages.list`, в том числе если письмо уже успели
     загрузить и пометить G); `message_label_uncertainty` удаляется каскадом.
     Отсутствие письма локально — не ошибка.
   - События применяются в хронологическом порядке (возрастание `historyId`;
     внутри record — детерминированный проход §11.1.1); при повторе catch-up с
     H0 все события окна применяются заново в том же порядке, итог сходится.
6. **Завершение (финальная транзакция).** На **последней** странице
   `history.list` (ответ без `nextPageToken`) в одной SQLite-транзакции:
   1. применить изменения этой страницы (с правилами шага 5);
   2. **финальная сверка полного набора писем**: удалить строки `messages` этого
      аккаунта с непустым `remote_id`, для которых
      `gmail_sync_gen IS NULL OR gmail_sync_gen <> G`. Удаляются только
      устаревшие данные; письма, подтверждённые в поколении G (загруженные в
      шаге 3 или подтверждённые в catch-up), остаются. Связанные
      `message_labels`, `message_bodies`, `attachments` удаляются каскадом схемы;
      файлы блобов — штатной очисткой `maintenance.rs`;
   3. установить `gmail_history_id = historyId_final` — `historyId` **из ответа
      `history.list` финальной страницы** (требования к значению — §11.1.1) — и
      `gmail_sync_state = NULL`; `gmail_sync_gen` остаётся G.
   Все три действия коммитятся или откатываются вместе. Если финальный
   `historyId` отсутствует в ответе (сбой протокола; подтверждено, что поле
   есть в ответе) или сверка не удалась — транзакция не
   выполняется целиком: курсор остаётся H0, `gmail_sync_state = 'history_catchup'`,
   повтор безопасен (см. §11.1.1 и §11.1.2). Fallback «снять состояние при
   отсутствии `historyId`» **не используется** (удалён в v0.5). Только после
   этой транзакции синхронизация считается завершённой; второй `profile.get`
   для установки курсора **не используется** (новый `profile.get` допустим
   только в атомарном переходе по `404`, §11.1.3).
7. **Устаревший курсор.** Если `history.list` с `startHistoryId` вернул `HTTP 404`
   (курсор слишком старый / отброшен Google, **[проверить]** порог), выполняется
   **атомарный переход §11.1.3**: `profile.get` → новый H0' → одна SQLite-
   транзакция `full_download`, H0', **новое поколение G+1** (с условным
   `UPDATE`, `rows_affected = 0` → переход не выполняется). При ошибке
   `profile.get` состояние, H0, генерация G и данные не меняются. Данные
   прошлого поколения не удаляются и остаются видимыми до успешной финальной
   сверки нового прохода; письма, реально удалённые на сервере, удалит её сверка
   (в новое поколение они не попадут: `messages.get` для них вернёт `404` или
   список их не вернёт).

Сводка по удалениям на сервере в период Full Sync (поколение G):

| Когда удалено | Где обнаруживается | Что происходит |
|---|---|---|
| До `messages.list` | В список не попадает | Если было локально с прежним поколением — удаляется финальной сверкой |
| После `messages.list`, до `messages.get` | `messages.get` → 404 | Письмо пропускается, не помечается G; локальная строка прежнего поколения удаляется финальной сверкой |
| После `messages.get`, во время загрузки | `messagesDeleted` в catch-up | Строка удаляется по catch-up (приоритет над списком) |
| После загрузки, между концом `messages.list` и catch-up | `messagesDeleted` в catch-up (окно от H0) | Строка удаляется по catch-up |
| Добавлено и удалено за время прохода | `messagesAdded` → `get` 404 и/или `messagesDeleted` | Строка не создаётся либо удаляется; не ошибка |

#### 11.1.1. Безопасная пагинация `history.list` (общая для Full Sync и инкрементальной синхронизации)

Правило: **исходный курсор `startHistoryId` остаётся неизменным на протяжении
всей логической операции; основной сохранённый курсор не продвигается, пока не
обработаны все страницы одной логической операции `history.list`.**

1. **Исходный курсор.** В начале операции один раз читается
   `accounts.gmail_history_id = C0` и фаза `gmail_sync_state`. Значение C0
   (для Full Sync — H0) не перечитывается и не заменяется до финальной
   транзакции. `gmail_sync_state IS NOT NULL` → сначала восстановление Full Sync
   (§11.1.2), обычная инкрементальная синхронизация не запускается.
2. **Все страницы.** Выполнять `history.list(startHistoryId = C0, pageToken = ...)`
   страница за страницей, пока ответ не придёт без `nextPageToken`. Признак
   завершения — только отсутствие `nextPageToken`; пустой `history` — не
   завершение, если есть `nextPageToken` **[проверить]**.
3. **Промежуточные страницы.** Изменения каждой **не финальной** страницы
   применяются идемпотентно и коммитятся в SQLite (чтобы не держать
   неограниченный объём в памяти), **без изменения `gmail_history_id`** (он
   остаётся C0). `pageToken` нигде не сохраняется.
4. **Промежуточное состояние не выглядит завершённым.** Пока операция идёт,
   аккаунт имеет состояние синхронизации «выполняется» (в памяти процесса,
   отдельно от `gmail_sync_state`); `last_sync_at`/время успешной синхронизации
   и статус «синхронизировано/актуально» обновляются только в финальной
   транзакции. После аварийного завершения и до успешного повтора UI не
   показывает «синхронизировано»; данные, применённые частично, не выдаются за
   полный результат.
5. **Финальная страница.** На **финальной** странице (ответ без `nextPageToken`)
   в одной SQLite-транзакции: применить изменения этой страницы, выполнить
   завершение Full Sync, если оно идёт по §11.1 (финальная сверка поколения,
   снятие `gmail_sync_state = NULL`), и установить
   `gmail_history_id = historyId_final` — `historyId` из ответа этой последней
   страницы. Ничто из этого не фиксируется по отдельности.
6. **Сбой до финальной транзакции.** При аварийном завершении или сетевой
   ошибке на любой странице курсор в SQLite остаётся C0 (или H0), `pageToken`
   нигде не сохранён. После перезапуска операция повторяется с
   `startHistoryId = C0` с первой страницы: все страницы заново применяются
   идемпотентно, затем финальная транзакция продвигает курсор. Пропустить
   необработанные страницы невозможно: курсор продвигается только в транзакции
   финальной страницы после обработки всех предыдущих, а потерянный `pageToken`
   не нужен, потому что повтор идёт с C0.
7. **Идемпотентность применения (нужна для повтора с C0):**
   - `messagesAdded` → если письма нет локально: `messages.get` + upsert по
     `remote_id` (повторное применение не создаёт дубль: уникальность
     `(account_id, remote_id)` для Gmail сохраняется); в Full Sync — с
     `gmail_sync_gen = G` (§11.1). Если письмо уже есть локально, событие —
     no-op: содержимое и метки не перезаписываются снимком (правила §11.1.1);
   - `labelsAdded`/`labelsRemoved` → привести строки `message_labels`/`flags` к
     указанному состоянию для пары (message, label) (set/unset, а не +=),
     для `UNREAD`/`STARRED`/`IMPORTANT` — биты `flags`; после однозначного
     события строка `message_label_uncertainty` этой пары удаляется; конфликт
     пары в одном record → идемпотентный upsert строки
     `message_label_uncertainty`;
   - `messagesDeleted` → удалить локальное письмо, если оно есть (в Full Sync —
     независимо от поколения; `message_label_uncertainty` — каскадом);
     отсутствие письма — не ошибка;
   - изменения, относящиеся к письму, которого нет в локальной базе (удалено
     раньше, не загружено или пришло до его появления), не прерывают операцию:
     `labelsAdded`/`labelsRemoved`/`messagesDeleted` для отсутствующего
     локального письма игнорируются, `messagesAdded` создаёт письмо (если его
     нет), а `get` → `404` означает «письма уже нет» и не является ошибкой.
     Если письмо не загружено из-за незавершённого Full Sync — сначала
     завершается Full Sync (§11.1.2).
8. **`HTTP 404` (устаревший `startHistoryId`)** на любой странице — курсор
   недействителен: прервать пагинацию, курсор **не продвигать** и выполнить
   атомарный переход к новому Full Sync по §11.1.3 (`profile.get` → новый H0' →
   одна транзакция: поколение G+1, `full_download`, H0'). При ошибке
   `profile.get` состояние, H0, генерация и прежние данные не меняются. Это
   относится и к инкрементальной синхронизации, и к catch-up внутри Full Sync.
   Прежнее поколение остаётся доступным до успешной финальной сверки нового
   Full Sync.
9. **`429`, `5xx`, таймауты, сетевые ошибки** — никогда не сбрасывают курсор и
   не запускают Full Sync: повтор той же страницы с backoff/`Retry-After`
   (в пределах лимита попыток); при исчерпании операция прерывается, курсор и
   `gmail_sync_state` остаются как были (для инкрементальной — C0 и NULL; для
   Full Sync — H0 и `full_download`/`history_catchup`), повтор — при следующей
   синхронизации с C0/H0. `404` от `messages.get` — не сетевая ошибка, а
   «письмо удалено» (правило 7 и §11.1).
10. **После финального коммита** следующий запуск начинает с `C_final`; ответ
    `history.list` с `historyId` отбрасывается только после успешного коммита.
    Вариант «взять новый `profile.get` после пагинации» не используется: его
    значение может перескочить через ещё не обработанные записи.

**Финальный курсор (подтверждено по документации в предыдущей проверке).**
Ответ `history.list` содержит поле `historyId`; при наличии `nextPageToken`
есть следующие страницы; когда `nextPageToken` отсутствует, полученный
`historyId` используется как новый cursor; устаревший `startHistoryId` может
давать `404` и требовать Full Sync. Поэтому:

- `C0` (или H0) не меняется до обработки всех страниц;
- промежуточные страницы применяются идемпотентно и коммитятся, но курсор не
  трогают;
- **финальная страница, окончательное применение изменений этой страницы,
  финальная сверка (для Full Sync), снятие `gmail_sync_state = NULL` и
  сохранение нового cursor выполняются в одной SQLite-транзакции**;
- новый cursor `historyId_final` берётся из `historyId` последнего ответа
  `history.list`, в котором **нет `nextPageToken`** (не из запроса с
  `pages`/`pageToken`, не из `profile.get` после пагинации).

Отдельно остаётся открытым вопрос формата ответа постранично (присутствует ли
`historyId` на промежуточных страницах) — для алгоритма это не важно, так как
промежуточные `historyId` игнорируются. Если финальная транзакция не
закоммичена, курсор остаётся C0/H0, `gmail_sync_state` — прежним; повтор с
C0/H0 идемпотентен.

**Сериализация `historyTypes`.** Gmail API принимает query-параметр
`historyTypes` повторяющимися значениями (REST-стиль Google: один параметр —
одно значение, например
`historyTypes=messageAdded&historyTypes=messageDeleted&historyTypes=labelAdded&historyTypes=labelRemoved`).
Запись через запятую `historyTypes=messageAdded,messageDeleted,...` — не
подтверждённая для этого API форма: поведение конкретной HTTP-библиотеки /
URL-энкодера (массив как повторяющийся ключ или как строка через запятую)
нужно проверить при реализации **[проверить: поведение выбранной
HTTP-библиотеки]**. Здесь не утверждается, что форма через запятую
эквивалентна повторяющемуся параметру; до подтверждения использовать
повторяющийся параметр.

**Официальные гарантии Gmail API, на которые опирается модель (сверено по
документации и discovery-документу Gmail API v1, 20.12.2026).**
Подтверждено документацией:
- `history.list` возвращает записи **в хронологическом порядке** (по
  возрастанию `historyId`); `startHistoryId` берётся из прошлого ответа,
  письма или треда; если `startHistoryId` вне доступного диапазона — HTTP 404;
  при отсутствии `nextPageToken` изменений больше нет, а возвращённый
  `historyId` можно сохранить как курсор; `historyId` обычно действителен не
  менее недели (в редких случаях — меньше).
- `History.labelsAdded[].labelIds` — «Labels added to messages in this history
  record», «Label IDs added to the message»; `History.labelsRemoved[].labelIds`
  — «Label IDs removed from the message». Это **дельты** по паре
  `(messageId, labelId)`, а не полный набор меток письма.
- `History.messagesAdded`/`messagesDeleted` несут сообщение (обычно только
  `id`/`threadId`); `History.messages` может содержать дубли;
  `Message.historyId` — «The ID of the last history record that modified this
  message»; `ListHistoryResponse.historyId` — «ID текущей history-записи
  ящика»; `history.list` возвращает **записи новее `startHistoryId`**.
- `messages.get` не даёт документированной гарантии свежести относительно
  обработанных History-записей: read-after-history consistency не заявлена.
Наблюдаемое, но не гарантированное: конкретный набор полей в `messagesAdded`
(`labelIds` обычно отсутствует), порядок массивов внутри одного record, задержка
появления событий, хранение истории дольше недели, обновление
`Message.historyId` при изменении только меток.
Предположения, **не используемые** моделью: сравнение `Message.historyId` с
`id` записей истории; что `messages.get` после `history.list` не старше
последней обработанной записи.

**Выбранная модель — History как журнал дельт меток (v0.10).** Метки письма —
это проекция упорядоченного журнала событий `labelsAdded`/`labelsRemoved`,
применённого к базовому состоянию в зафиксированной точке курсора.

Правила:
1. **Метки существующего письма меняются только дельтами History.** Для пары
   `(messageId, labelId)` событие `labelsAdded` — set (метка есть),
   `labelsRemoved` — unset (метки нет); для `UNREAD`/`STARRED`/`IMPORTANT` —
   биты `flags`, для остальных — строки `message_labels`. Полный снимок
   `messages.get` **никогда** не заменяет метки письма, уже существующего
   локально, и не применяется поверх событий того же письма.
2. **Порядок.** Записи History применяются в порядке возрастания `historyId`
   (документированный хронологический порядок; страницы — в порядке ответа).
   Внутри одной записи порядок массивов не гарантирован и не используется —
   выполняется детерминированный проход (ниже). Повтор записи с тем же
   `historyId` идемпотентен; запись с `historyId ≤ C0` пропускается.
3. **Детерминированный проход по одной History record:**
   1. Собрать множества id и пар `(messageId, labelId)` из четырёх массивов;
      обрабатывать отсортированными (порядок ответа не влияет).
   2. `messagesDeleted` — первым: удалить локальное письмо (если есть; каскад
      удаляет `message_label_uncertainty`); события меток этого record для
      удалённого письма игнорируются; `messagesAdded` того же record для
      удалённого id пропускается (постоянное удаление приоритетнее).
   3. `messagesAdded` — следующим: если письмо уже есть локально (дубль
      события, письмо загружено Full Sync), это no-op: содержимое и метки не
      перезаписываются. Если письма нет — `messages.get`: содержимое + upsert,
      базовые метки — **только в точке создания** (правило 4). В Full Sync
      выставляется `gmail_sync_gen = G`. `get` → `404` — письма уже нет
      (штатный пропуск); `429`/`5xx`/сеть — ошибка страницы, страница не
      коммитится, cursor не продвигается.
   4. `labelsAdded`/`labelsRemoved` — после `messagesAdded`: для каждой пары
      `(messageId, labelId)`:
      - пара в обоих массивах одного record — **неоднозначно**: состояние не
        меняется, в `message_label_uncertainty` делается upsert
        `(message_id, label_id, detected_history_id = id записи,
        reason='ambiguous_record')` (правило 6);
      - только `labelsAdded` — set; только `labelsRemoved` — unset; после
        применения однозначного события строка `message_label_uncertainty`
        этой пары (если была) удаляется: итог определяется последним событием
        независимо от прежнего неизвестного состояния;
      - `labelId` неизвестен локально (нет `mailboxes.remote_key`) — обновить
        `labels.list` в пределах операции; если метка всё ещё не найдена —
        состояние не менять, upsert `message_label_uncertainty` с
        `reason='unknown_label'`; фиктивный mailbox не создаётся;
      - письмо отсутствует локально (удалено, не загружено) — событие
        игнорируется (правило 8).
   5. Все операции одной страницы применяются в одной SQLite-транзакции
      (транзакция страницы); промежуточная страница коммитится без продвижения
      cursor. Финальная страница применяется в финальной транзакции вместе с
      cursor (п. 1–6 выше).
4. **Базовый снимок `messages.get` — только в точке создания.**
   - `messagesAdded` в окне: снимок S, полученный при обработке записи
     создания `R_a`, задаёт содержимое и начальные метки нового письма; затем
     к нему применяются все последующие события меток этого письма из того же
     и следующих records окна в порядке `historyId` (включая события, уже
     отражённые в S, — set/unset идемпотентны). Если после создания в окне
     есть события пары, итог определяется последним из них, а не снимком;
     устаревший снимок не может затереть более новое событие журнала.
   - Full Sync: снимок `messages.get` из `messages.list` задаёт базовые метки
     и содержимое писем, существующих на момент загрузки; затем catch-up от H0
     применяет журнал `(H0, C_final]` в порядке `historyId`. Для пары с
     событиями в окне итог — последнее событие; без событий — снимок (состояние
     не менялось). Старые строки `message_label_uncertainty` перебазированного
     письма при установке нового базового снимка удаляются, затем catch-up
     может создать их заново.
   - **Остаточное предположение Full Sync (не доказано документацией):**
     снимок `messages.get` для уже существовавшего письма отражает состояние
     на момент запроса, то есть включает изменения, случившиеся до H0.
     Read-after-write/линеаризуемость `messages.get` отдельно не
     документированы; это то же базовое предположение, на котором построен
     официальный `guides/sync` (Full Sync = `messages.list` + `messages.get`,
     затем partial sync). Инкрементальная синхронизация меток от снимка не
     зависит. При подозрении на устаревший базовый снимок выполняется новый
     Full Sync (он же выполняется по `404`).
5. **Доказательство сохранности изменений.**
   Инвариант `I(C)`: после коммита cursor `C` локальные письма, метки и флаги
   равны состоянию Gmail в точке `C`, кроме пар из `message_label_uncertainty`
   (они явно помечены как недостоверные). База: финальная транзакция Full Sync
   — базовый снимок + полный упорядоченный журнал `(H0, C]`; по правилу 4 для
   каждой пары с событиями в окне итог даёт последнее событие, без событий —
   базовый снимок. Шаг: из `I(C0)` применяется полный упорядоченный журнал
   `(C0, C_final]` (документированы полнота и хронологический порядок; при
   отсутствии `nextPageToken` изменений больше нет). Для пары с событиями в
   окне последнее событие задаёт состояние `C_final` независимо от исходного;
   пара без событий не менялась сервером в окне и остаётся верной. Новое письмо
   создаётся из снимка в точке `R_a`, затем к нему применяется весь хвост
   журнала `(R_a, C_final]`; если хвост пуст — письмо не менялось; если
   непуст — итог определяется последним событием хвоста. Дубли записей и
   повторы после сбоя идемпотентны (set/unset, upsert, delete, upsert
   `message_label_uncertainty`). Следовательно, финальная транзакция
   «последняя страница + cursor» не теряет необработанных событий, а модель не
   требует гарантии свежести `messages.get` для применения меток.
6. **Неоднозначная пара `(messageId, labelId)` (одна и та же пара в
   `labelsAdded` и `labelsRemoved` одного record).** Порядок массивов внутри
   record не документирован и не угадывается; снимок `messages.get` после
   истории не используется как разрешение конфликта (его свежесть не
   доказуема). Пара не применяется; сохраняется строка
   `message_label_uncertainty` (п. 3.4). Строка разрешается: (а) любым
   последующим однозначным событием той же пары — применяется set/unset и
   строка удаляется; (б) удалением письма — каскад; (в) новым базовым снимком
   Full Sync. До разрешения строка остаётся, даже если синхронизация
   завершилась: аккаунт/письмо показывают недостоверность меток, а не
   «синхронизировано без оговорок». Cursor может продвигаться за такую запись:
   неоднозначность сохранена в SQLite и последующие события не пропускаются
   (блокировка cursor здесь только остановила бы весь аккаунт и не дала бы
   API-гарантии разрешения).
7. **Запрет устаревшего снимка поверх нового состояния.** В коде нет пути,
   записывающего `labelIds` из `messages.get` поверх меток существующего
   локального письма или после применённых событий его журнала; нет
   `dirty_messages` и финального `messages.get`-разрешения. `Message.historyId`
   не используется.
8. **События для локально отсутствующего письма (J).** `labelsAdded`/
   `labelsRemoved`/`messagesDeleted` игнорируются без ошибки: локального
   состояния нет, а при будущем создании (`messagesAdded` или Full Sync)
   базовый снимок берётся уже после этих событий. Если в том же окне до
   `messagesAdded(m)` встречались события меток для `m`, то при создании `m`
   соответствующие пары сразу записываются в `message_label_uncertainty`: без
   этого пришлось бы предполагать, что снимок `get` старше/новее событий до
   создания. Неоднозначная пара для отсутствующего письма не хранится.
9. **Восстановление после сбоя и повтор.** Промежуточные страницы коммитятся
   без продвижения cursor; после аварии до финальной транзакции `history.list`
   повторяется с C0/H0. Повтор сходится к тому же состоянию; во время повтора
   локальные метки могут временно пройти через более ранние значения журнала,
   что не является потерей данных (итог после повтора и стабильного состояния
   корректен). Строки `message_label_uncertainty` upsert-ятся в тех же
   транзакциях.

**Почему снимок `messages.get` не используется для разрешения конфликта и
почему устаревший снимок не перезаписывает метки.** `messages.get`,
вызванный после History, может вернуть состояние письма на момент запроса —
более новое или более старое относительно обработанных записей; документация
Gmail API не гарантирует ни одного из направлений. Поэтому снимок никогда не
применяется после событий меток того же письма как окончательное состояние, а
конфликтная пара не разрешается снимком: она остаётся в
`message_label_uncertainty` до разрешающего события или нового базового снимка
Full Sync. Более новый снимок при создании письма безопасен: события журнала,
уже вошедшие в него, будут повторно применены следующей синхронизацией как
set/unset (идемпотентно) и не потеряются.

*Версия состояния письма (`Message.historyId`).* Официальный ресурс Gmail
Message содержит поле `historyId` с формулировкой «The ID of the last history
record that modified this message» (сверено с документацией 20.12.2026).
Не подтверждено, обновляется ли поле при изменении только меток и сравнимо ли
его значение с `id` записей `history.list`. Модель v0.10 **не опирается** на
`Message.historyId`: поле не используется ни как версия, ни для отбрасывания
устаревших событий (открытый вопрос §21, п. 20).

**Семантика cursor (обязательные правила).**
- `accounts.gmail_history_id` = `C` — **зафиксированный** курсор. Инвариант
  `I(C)` — §11.1.1, правило 5: все события с `historyId ≤ C` применены (кроме
  пар из `message_label_uncertainty`), необработанных событий с
  `historyId ≤ C` нет.
- Событие считается **обработанным**, только когда его изменения (и строки
  `message_label_uncertainty`, и `messagesDeleted`, и базовый снимок нового
  письма) закоммичены в SQLite. Обработанные события не удаляются из журнала
  Gmail по нашей инициативе: журнал перечитывается с `C`, пока новый cursor не
  закоммичен.
- **Cursor продвигается только в финальной транзакции** (последняя страница
  ответа без `nextPageToken`): изменения финальной страницы + финальная сверка
  Full Sync + новые данные нового `messagesAdded` + `gmail_sync_state = NULL` +
  `gmail_history_id = historyId_final` — одна атомарная SQLite-транзакция.
  Промежуточные страницы коммитят изменения без сдвига cursor.
- **Нельзя продвигать cursor, если события не применены**: ошибка `messages.get`
  для нового письма, ошибка применения страницы, отсутствие `historyId_final`,
  сбой финальной транзакции — cursor остаётся `C0`/H0, операция повторяется с
  него. Пропуск или отбрасывание событий при продвижении не допускается.
- **Повторный запуск**: `history.list` заново с `C0`/H0 (сохранённый
  `pageToken` не используется), все страницы применяются заново идемпотентно;
  финальная транзакция снова атомарна. После её коммита следующий запуск идёт
  с `C_final`.
- **`404` от `history.list`** на любой странице: cursor недействителен, не
  продвигается; атомарный переход §11.1.3 (новый `profile.get` → H0', новое
  поколение G+1 Full Sync). Изменения, не вошедшие в историю до истечения
  срока её хранения, восстанавливаются не дельтами, а финальной сверкой нового
  Full Sync.
- **Неоднозначные пары не блокируют cursor**: они сохранены в
  `message_label_uncertainty` вместе с `detected_history_id`, последующие
  события пары продолжают применяться; статус не маскирует их как
  синхронизированные. Если применить событие невозможно из-за ошибки БД/сети —
  транзакция страницы откатывается, cursor не двигается.

**Сравнение вариантов (критерии из постановки).**

| Вариант | Потеря изменений | Идемпотентность / повтор | Сбой приложения | Запросы к Gmail | Сложность SQLite | Влияние на Full Sync |
|---|---|---|---|---|---|---|
| A. `dirty`-письма + финальный `messages.get` с заменой меток (v0.9, заблокирован) | зависит от недоказанной свежести снимка | повторный `get` ок | пропущенные события теряются при устаревшем снимке | +1 `get` на dirty-письмо | `dirty_messages` в памяти + финальная транзакция | чинится тем же механизмом |
| B. Отдельная очередь сырых History records в SQLite до применения | сохраняет, но дублирует журнал Gmail | нужен дедуп по `historyId` | очередь переживает перезапуск | те же страницы History | новая таблица событий, сложнее транзакции и рост БД | те же события + очередь |
| C. **Журнал дельт меток (выбрано)** | нет: последнее событие пары задаёт итог, неоднозначность помечена явно | set/unset, upsert, delete; повтор с C0 сходится | повтор с C0/H0; промежуточные коммиты без cursor | без лишних `get`; `get` только для новых `messagesAdded` | +1 маленькая таблица `message_label_uncertainty` | базовый снимок + catch-up от H0 по тем же правилам |
| D. Блокировать cursor при любой неоднозначной паре до `messages.get` | не теряет, но синхронизация аккаунта останавливается навсегда без гарантии разрешения | повтор вечный | тупик после перезапуска | +`get`, который ничего не доказывает | проще не становится | блокирует Full Sync |

**Остаточные ограничения модели (явно фиксируются).**
1. **Базовое предположение Full Sync** (правило 4): снимок `messages.get` для
   уже существовавшего письма отражает его состояние на момент запроса
   (включая изменения до H0). Отдельной гарантии API на это нет; лечение —
   новый Full Sync. Инкрементальная синхронизация меток от этого не зависит.
2. **Неоднозначная пара** `(messageId, labelId)` в одном record не может быть
   разрешена средствами Gmail API автоматически без доказанной свежести
   снимка. Она остаётся помеченной в `message_label_uncertainty` до
   однозначного события той же пары, удаления письма или нового базового
   снимка Full Sync; UI/статус обязаны показывать недостоверность, а не
   выдавать её за актуальное состояние. Это сознательный безопасный режим.
3. **Неизвестный локально `labelId`** (метка создана на сервере, `labels.list`
   ещё не обновлён): refresh `labels.list` в пределах операции; если метка не
   найдена — пометка `uncertain` с `reason='unknown_label'`, фиктивная метка не
   создаётся.
4. **Хранение истории**: обычно ≥ недели, в редких случаях меньше; после
   `404` остаток окна не восстанавливается дельтами, а новым Full Sync (базовый
   снимок + сверка). Промежуточные изменения до `404` не теряют итоговой
   истинности, так как новый Full Sync перебазирует состояние.
5. **Локально не хранимые письма** (если Full Sync хранит не все письма
   ящика): события меток/удаления для них игнорируются, так как локального
   состояния нет; при появлении письма позже берётся новый базовый снимок.
6. **Временное промежуточное состояние при повторе** с C0/H0 после сбоя: метки
   могут на короткое время пройти через более ранние значения журнала; потери
   данных нет, итог после повтора корректен (п. 9 правил).
7. Модель опирается на документированные полноту и хронологический порядок
   `history.list` и на семантику дельт `labelsAdded`/`labelsRemoved`. Отдельной
   гарантии на порядок массивов внутри одной record нет — поэтому внутри
   record используется детерминированный проход и пометка конфликта, а не
   угадывание.

#### 11.1.2. Восстановление незавершённого Full Sync после перезапуска

Выбранный вариант: **не продолжать сохранённый `messages.list` с `pageToken`, а
при обнаружении незавершённого Full Sync повторить текущую фазу с начала,
используя идемпотентный upsert и сохранённые H0 и поколение G**. Обоснование:
`pageToken` списка писем Gmail не гарантированно действителен между сессиями и
при изменении ящика **[проверить]**; хранение и валидация токена усложняют
состояние и создают риск «токен устарел / выдан для другой выборки». Полный
повтор дороже по трафику, но безопасен и проще: upsert по `remote_id` не
дублирует письма, уже сохранённые до сбоя.

Восстановление по `gmail_sync_state` при старте (и перед любой синхронизацией
`kind = 'gmail'`). Восстановление **не создаёт новое поколение**: используется
сохранённое `accounts.gmail_sync_gen = G`; новый G — только при новом Full Sync
с шага 1.

| `gmail_sync_state` | Что произошло | Действие после запуска |
|---|---|---|
| `NULL` | Обычный режим | Инкрементальная синхронизация от `gmail_history_id` по §11.1.1 |
| `'full_download'` | Сбой во время `messages.list`/загрузки писем | Шаги 3–6 §11.1 с **сохранёнными H0 и G** (без нового `profile.get`; `history.list` от H0 в финале догонит изменения): `messages.list` — с первой страницы, upsert идемпотентен, письма подтверждаются в том же поколении G |
| `'history_catchup'` | Список писем завершён, сбой в catch-up | `history.list` от **сохранённого H0** по §11.1.1 (шаги 5–6) с поколением G; курсор и `gmail_sync_state` меняются только в финальной транзакции |

Матрица аварийных завершений:

| # | Точка сбоя | Состояние SQLite после сбоя | Что делает RustMail после запуска |
|---|---|---|---|
| A | До коммита транзакции шага 1 | Ничего не изменено: старый курсор, `gmail_sync_state = NULL`, старое `gmail_sync_gen` | Обычная инкрементальная синхронизация; сбой не оставил следов, поколение не израсходовано |
| B | Во время `full_download` (включая сбой после части закоммиченных страниц) | `gmail_sync_state = 'full_download'`, курсор H0, поколение G | Шаги 3–6 с H0 и G: список с первой страницы, уже загруженные письма имеют G и остаются видимыми; `get` → 404 пропускается; курсор — только в финальной транзакции |
| C | Между последней страницей `messages.list` и транзакцией перехода | `'full_download'`, H0, G (переход не зафиксирован) | Как B: список проходится заново с первой страницы; catch-up начинается только после полного списка в этом запуске |
| D | Во время `history_catchup` (на любой странице) | `'history_catchup'`, H0, G | Catch-up от H0 по §11.1.1: события окна применяются заново в том же хронологическом порядке, идемпотентно (set/unset, upsert, delete; строки `message_label_uncertainty` upsert-ятся); повторный `messagesAdded` существующего письма — no-op; удаления из `messagesDeleted` повторяются; курсор и состояние — в финальной транзакции |
| E | Во время финальной транзакции | Либо откат целиком (как D), либо коммит целиком | При откате — повтор как D; при коммите — полный успех |
| F | После финального коммита, до обновления UI | `gmail_sync_state = NULL`, курсор `C_final`, устаревшие письма удалены, поколение G | Синхронизация завершена; следующий запуск — инкрементальный от `C_final`; UI после перезапуска получает согласованное состояние |
| G1 | `history.list` → `HTTP 404`, сбой `profile.get` нового H0' | Состояние, H0, генерация G и данные прежних поколений не изменены (`history_catchup`/H0/G) | Ничего не сброшено: при следующей синхронизации повтор `history.list` от H0 снова даст 404 и повторит переход §11.1.3; прежние данные остаются видимыми |
| G2 | `history.list` → `HTTP 404`, `profile.get` успешен, сбой до коммита атомарной транзакции §11.1.3 | Прежние `history_catchup`/H0/G; H0' и G+1 не записаны | Повтор с H0 → 404 → новый `profile.get` → H0', G+1; старые данные не тронуты |
| G3 | Сбой после коммита транзакции §11.1.3, во время нового `full_download` | `full_download`, новый H0', поколение G+1; письма прежних поколений видимы | Продолжение новой генерации как B: `messages.list` с первой страницы с H0' и G+1, без нового `profile.get`; финальная сверка удаляет только после подтверждения нового прохода |
| H | «Курсор продвинут, а состояние не снято» или «состояние снято без курсора/сверки» | Невозможно | Курсор, снятие `gmail_sync_state = NULL` и финальная сверка выполняются в одной SQLite-транзакции (шаг 6 §11.1; fallback v0.4 удалён) |

Правила:

- Пока `gmail_sync_state IS NOT NULL`, синхронизация не объявляется
  завершённой (в т. ч. при частичном успехе и при ошибке): статус аккаунта и
  UI не показывают «синхронизировано», фоновый цикл не переходит к
  инкрементальной синхронизации, `last_sync_at` не обновляется.
- При восстановлении существующего незавершённого Full Sync новый `profile.get`
  не вызывается: `H0` сохранён на шаге 1 (или атомарной транзакцией §11.1.3) и
  не заменяется значениями из отдельных `messages.get`; поколение G также не
  меняется. Исключение — переход по `HTTP 404` (§11.1.3): это **новый** Full
  Sync, ему нужен новый `profile.get` и новое поколение G+1.
- Повторное применение уже загруженных писем безопасно (upsert по `remote_id`,
  блобы по существующему хранилищу); вложения догружаются по штатным правилам.
- Частично загруженные письма не приводят к потере остальных:
  `gmail_sync_state = 'full_download'` заставляет снова пройти весь список.
- Catch-up через `history.list` начинается только при `history_catchup`, то есть
  после полного завершения списка `messages.list` (шаг 4).
- `HTTP 404` на `history.list` в любой фазе → атомарный переход §11.1.3:
  `profile.get` → H0', затем одна SQLite-транзакция `gmail_sync_state =
  'full_download'`, H0', поколение G+1; при ошибке `profile.get` ничего не
  меняется; до финальной сверки нового прохода прежние поколения не удаляются.
- Сбой транзакции финальной страницы откатывает и изменения страницы, и
  финальную сверку, и курсор, и снятие `gmail_sync_state`: состояние остаётся
  `history_catchup`, повтор безопасен.
- Финальный `historyId` подтверждён (§11.1.1); если он всё же отсутствует в
  последнем ответе без `nextPageToken`, финальная транзакция не выполняется:
  `gmail_sync_state` остаётся `history_catchup`, курсор — H0, снятие состояния
  без курсора запрещено (это сбой протокола, а не штатное восстановление).
- Дефект «установить `gmail_sync_state = NULL` при неудаче» из v0.4 устранён:
  состояния `NULL` без подтверждённого финального курсора и завершённой
  сверки не бывает.

Оговорки API (сверено 20.12.2026): хронологический порядок записей
`history.list` (возрастание `historyId`) и правила `nextPageToken`/`404`
подтверждены документацией и используются моделью §11.1.1; внутри одной record
порядок массивов не документирован и не используется (детерминированный
проход). Остаются **[проверить]**: формат `historyId` (строковое число без
интерпретации как даты/времени), наличие `historyId` на промежуточных
страницах (не влияет на алгоритм — используется только финальный ответ), срок
хранения истории в конкретном ящике (обычно ≥ недели, в редких случаях
меньше), поведение `history.list` при удалении письма, которое не было
загружено.

#### 11.1.3. Атомарный переход `history_catchup → full_download` по `HTTP 404`

Условия: текущая фаза `'history_catchup'` (или инкрементальная синхронизация с
`gmail_sync_state IS NULL`), `history.list` вернул `HTTP 404` (устаревший
`startHistoryId`). Данные прежних поколений и текущая синхронизация не
меняются до успешного коммита перехода.

Порядок:

1. **Сериализация.** Синхронизация аккаунта выполняется под per-account
   operation mutex синхронизации (тот же координатор `sync_coordinator.rs`);
   второй параллельный Full Sync этого аккаунта не запускается, пока первый
   не завершится/не прервётся. Дополнительно переход защищён условным
   SQL `UPDATE` (шаг 3), поэтому даже при потере блокировки процесса
   (перезапуск) два перехода не могут одновременно создать две генерации.
2. **Новый H0'.** Без изменения SQLite выполнить `GET users/me/profile`
   (`profile.get`) → новый `historyId` H0'. Пока идёт запрос (в т. ч. refresh
   access token по §12), состояние `history_catchup`, старый H0, поколение G и
   данные не меняются.
   - **Ошибка `profile.get`** (сеть, таймаут, `5xx`, `401` после refresh,
     `reauth_required`): переход не выполняется; `gmail_sync_state`, H0,
     `gmail_sync_gen` и прежние письма остаются как были; ошибка возвращается
     вызывающему; повтор при следующей синхронизации снова начнётся с
     `history.list` от H0 и при 404 повторит этот переход.
3. **Атомарная транзакция перехода** (одна SQLite-транзакция):
   ```sql
   UPDATE accounts
      SET gmail_history_id = :h0_new,
          gmail_sync_state = 'full_download',
          gmail_sync_gen    = COALESCE(gmail_sync_gen, 0) + 1
    WHERE id = :account_id
      AND gmail_sync_state IN ('history_catchup')
      AND gmail_sync_gen = :g_expected
      AND gmail_history_id = :h0_expected;
   ```
   (для перехода из инкрементального режима — `gmail_sync_state IS NULL` и
   ожидаемый `gmail_history_id = C0`; условие то же по смыслу).
   Если `rows_affected = 0` — аккаунт удалён или состояние/генерация/курсор
   изменились другим путём: транзакция откатывается, Full Sync не запускается,
   вызывающий перечитывает аккаунт (нет строки → `NotFound`; иное состояние →
   действует по фактическому состоянию). Если `rows_affected = 1` — коммит:
   новая генерация G+1, новый H0', фаза `full_download`. После коммита
   выполняется обычный Full Sync §11.1 с шага 2 (`labels.list` → `messages.list`
   с первой страницы); `profile.get` повторно не вызывается.
4. **Сбой после коммита** (до/во время нового `messages.list`): после
   перезапуска состояние `full_download`, H0', G+1 однозначно найдены; §11.1.2
   продолжает новую генерацию с первой страницы `messages.list`, без нового
   `profile.get`. **Сбой до коммита**: остаётся `history_catchup`, H0, G;
   следующий запуск повторит `history.list` от H0 → 404 → переход заново.
5. **Совместимость с финальной очисткой поколений.** Финальная сверка
   (транзакция финальной страницы §11.1.1) удаляет/скрывает только письма,
   не подтверждённые в текущем поколении G+1. Пока новый Full Sync не завершён,
   письма прежних поколений (`gmail_sync_gen IS NULL` или `<> G+1`) остаются
   доступными. В частности, данные генерации G и более ранних не удаляются в
   момент перехода §11.1.3 — только после успешного завершения нового прохода.
6. **Несколько ресурсов/аккаунтов.** Переход касается одного аккаунта Gmail;
   блокировка синхронизации per-account, общий lifecycle lock секретов
   удерживается только внутри refresh токена (§12) и не удерживается во время
   `profile.get`/`messages.list`.

### 11.2. Инкрементальная синхронизация

Перед запуском: `gmail_sync_state IS NOT NULL` → восстановление Full Sync
(§11.1.2), инкрементальная синхронизация не выполняется.

`GET users/me/history?startHistoryId={C0}&historyTypes=messageAdded&historyTypes=messageDeleted&historyTypes=labelAdded&historyTypes=labelRemoved`
(https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.history/list),
где `C0 = accounts.gmail_history_id`. Несколько значений `historyTypes`
передаются повторяющимся query-параметром; форма через запятую не
подтверждена и должна быть проверена на выбранной HTTP-библиотеке (§11.1.1
«Сериализация `historyTypes`»).

Страницы обрабатываются по **тому же правилу пагинации §11.1.1**, что и
catch-up:

- `C0` не меняется до обработки всех страниц;
- изменения промежуточных страниц фиксируются идемпотентно без смены курсора;
- **финальная страница, окончательное применение её изменений, финальная
  сверка (здесь не требуется, т. к. это инкрементальная синхронизация),
  сохранение `gmail_history_id = historyId_final` и снятие
  `gmail_sync_state` (если оно было установлено) выполняются в одной SQLite-
  транзакции**;
- `historyId_final` берётся из `historyId` последнего ответа `history.list`
  без `nextPageToken` (§11.1.1).

При сбое/аварийном завершении посреди пагинации после перезапуска
синхронизация повторяется с `C0`; `pageToken` не сохраняется. Порядок событий
внутри одного History record — детерминированный, по §11.1.1 (не зависит от
порядка массивов `messagesAdded`, `messagesDeleted`, `labelsAdded`,
`labelsRemoved`).

Применение — модель журнала дельт §11.1.1: `messagesAdded` → если письма нет,
`get` + upsert (снимок даёт содержимое и базовые метки только в точке
создания; `get` → `404` — письма уже нет, не ошибка); если письмо уже есть —
no-op без перезаписи меток/содержимого. `labelsAdded`/`labelsRemoved` →
set/unset пары `(message, label)` в хронологическом порядке: строки
`message_labels` (для `SENT`/`DRAFT`/`INBOX` и пользовательских меток), для
`UNREAD`/`STARRED`/`IMPORTANT` — биты `flags`; неоднозначная пара не
применяется и пишется в `message_label_uncertainty` (`reason='ambiguous_record'`),
последующее однозначное событие пары применяется и удаляет пометку;
неизвестный локально `labelId` → refresh `labels.list`, иначе пометка
`reason='unknown_label'`. `messagesDeleted` → удаление локального письма (и
блобов по штатной очистке), пометки каскадом. Правила для отсутствующих
локально писем — §11.1.1, правило 8. `messages.gmail_sync_gen` при
инкрементальной синхронизации не выставляется: поколение относится только к
Full Sync, а письма инкрементальной синхронизации следующая полная
синхронизация подтвердит или удалит своей финальной сверкой. Финальный
`messages.get` для разрешения конфликтов и `dirty`-письма **не используются**.

`HTTP 404` от `history.list` → курсор устарел; выполняется атомарный переход
§11.1.3 (`profile.get` → новый H0' → одна транзакция: `gmail_sync_state =
'full_download'`, H0', поколение G+1); при ошибке `profile.get` состояние и
курсор не меняются; данные аккаунта не удаляются до финальной сверки нового
Full Sync; курсор в момент 404 не продвигается. `429`/`5xx`/сетевые ошибки —
повтор той же страницы с backoff/`Retry-After`, курсор не сбрасывается и не
продвигается. Финальный курсор — по §11.1.1 (подтверждён, вопрос закрыт).

Фон для `kind = gmail`: периодический цикл по `sync_interval_s` (IDLE не
используется); диспетчеризация по `kind` в `background_sync.rs`/`sync_coordinator.rs`.

### 11.3. Метки, флаги и папки

`mailboxes.role` расширять не нужно (CHECK допускает только `inbox, sent, drafts,
trash, spam, archive, all, custom`). Соответствие:

- **Системные папки (mailbox roles):** `INBOX` → `inbox`, `SENT` → `sent`,
  `DRAFT` → `drafts`, `TRASH` → `trash`, `SPAM` → `spam`; `ARCHIVE` — виртуальное
  представление «все письма без INBOX» (роль `archive` при необходимости
  синтетической метки, без отдельной Gmail-метки).
- **Пользовательские метки:** `mailboxes` с `role = 'custom'`, `remote_key` =
  labelId; письмо может быть в нескольких метках — это строки `message_labels`.
- **Флаги сообщений:** `UNREAD`, `STARRED`, `IMPORTANT` — биты `messages.flags`
  (как у IMAP), а не mailbox roles.
- **Виртуальные представления UI:** «Непрочитанные», «С закладкой», «Важные» —
  фильтры по `flags`, не строки `mailboxes`.

Существующая модель `message_labels` (N:N) сохраняется; единственного поля `folder`
у письма не вводим. `mailboxes.unread_count`/`total_count` для Gmail
поддерживаются по мере необходимости.

### 11.4. Отправка и черновики

**Реализовано (v0.20, 24.12.2026):** `services/gmail_write.rs::GmailWriteService` +
`GmailWriteBackend`/`GmailHttpBackend` (`services/gmail.rs`). Операции:
`POST users/me/messages/send`, `POST users/me/drafts`, `GET users/me/drafts/{id}`
(`drafts.get`), `PUT users/me/drafts/{id}`, `DELETE users/me/drafts/{id}`;
`GET users/me/drafts` используется только для поиска дубля по
`rfc822msgid:<Message-ID>` (до 3 страниц) перед `drafts.create`. Права —
подтверждённое `gmail.modify` (`gmail_permissions`), иначе
`oauth_gmail_write_scope_required`. Токен — `TokenManager` через `GmailTokens`;
`401` сбрасывает кэш токена и даёт `oauth_reauth_required`. MIME — существующий
`build_mime`; лимиты: raw ≤ 25 МиБ, base64url ≤ 35 359 440 байт. Локальный draft
хранит Gmail draft id в `drafts.remote_key`: повторное сохранение делает
`drafts.update`, отсутствие ключа — дедупликация по Message-ID + `drafts.create`;
операции с черновиками сериализуются mutex. При неопределённом результате
`drafts.create` возвращается `DraftSyncState::Failed`, локальный черновик
сохраняется, повтор дедуплицируется по Message-ID. Для `messages.send`
неопределённый транспортный результат (timeout/Io/обрыв ответа) →
`SendReport::Indeterminate`, автоматического повтора нет. Отправка и черновики
подключены к существующим IPC `send_message`, `sync_draft`, `delete_draft`;
изменение/удаление писем, метки, архив/спам/корзина не реализованы.

**Проект (ранняя версия раздела):** Gmail-письма отправляются через Gmail API `messages.send`, не через
SMTP (https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.messages/send).
MIME собирается существующим `build_mime` (`adapters/smtp.rs`) — RFC 5322/MIME уже
проверен тестами; байты кодируются base64url без padding в `raw`. Запрос:
`POST users/me/messages/send` с `{ "raw": "...", "threadId": "..." }` (threadId —
если это ответ в существующем потоке). Ответ `{ id, threadId, labelIds }`:
сохраняем связь локального письма с `remote_id`/`thread_key`, помечаем как
отправленное, при необходимости — копия в `SENT`. Ошибка `4xx` до принятия (400
некорректный запрос, 403/401 до отправки) — однозначный отказ; `401` — обновить
токен и повторить запрос отправки **один раз** (запрос точно не был принят
сервером). Принятое правило неопределённого результата — §11.5.

### 11.5. Неопределённый результат отправки (Gmail и SMTP)

Правило RustMail сохраняется и распространяется на Gmail API:

- Если запрос мог быть принят сервером, а ответ потерян (таймаут/обрыв после
  отправки тела запроса; для SMTP — после передачи данных, `DeliveryOutcome::Indeterminate`),
  состояние — **неопределённое**: `SendReport::Indeterminate { message_id, detail }`,
  черновик не удаляется, автоматического повтора нет.
- Проверка: для Gmail — попытка найти письмо по `Message-ID` (заголовок
  `rfc_message_id`) в `SENT` (`messages.list?labelIds=SENT&q=rfc822msgid:<id>` или
  поиск по threadId, **[проверить]** синтаксис `q`); для SMTP — прежняя проверка по
  сохранённой копии/`server_saves_sent`. Если результат однозначен — обновить
  состояние; если нет — пользователь выбирает «письмо отправлено» / «отправить
  снова» / «оставить черновик».
- Обновление OAuth-токена после однозначного `401`/`535`/`AUTHENTICATE NO` до
  отправки письма — повторная авторизация, а не повторная отправка; она не
  смешивается с неопределённым результатом доставки.

## 12. TokenManager

**Проект.** Ключевые сущности:

- Кэш access token: `(account_id, resource)` → `{ token, expires_at }` только в
  памяти. Не в SQLite, не во frontend, не в логах.
- Refresh token: ровно одна **активная** запись в Windows Credential Manager
  через `SecretStore`, на которую указывает `accounts.oauth_secret_ref`
  (проект миграции `0012`, §15). Ключ версионированный:
  `rustmail-oauth:{account_id}:v{version}` (`version` —
  `accounts.oauth_secret_version`, целое ≥ 1). Значение — сам refresh token
  строкой, без JSON-обёртки. Лимит размера `WindowsSecretStore`
  (`MAX_BLOB = 5 * 512` байт по коду адаптера; официальный предел Credential
  Manager **[проверить]**) для refresh token достаточен; при превышении — ошибка
  хранилища. Ключ **никогда не выводится из `account_id` при чтении**: чтение
  идёт только по `oauth_secret_ref` из SQLite. Ключи `rustmail-oauth:{id}`
  прежнего формата v0.4 не используются: OAuth ещё не реализован, таких записей
  в Credential Manager нет.
- **Модель блокировок (§12.1).** Две блокировки и строгий порядок их захвата:
  - `account_op[account_id]` — per-account operation mutex (async), первый в
    порядке захвата. Удерживается **на протяжении всей операции**, включая
    сетевой запрос refresh и сохранение результата, для: refresh access token
    (в т. ч. ротации refresh token), повторной авторизации, удаления аккаунта,
    очистки/удаления секретов этого аккаунта; single-flight на
    `(account_id, resource)` и повторная проверка кэша выполняются уже под ним.
  - `lifecycle_lock` — один общий per-process mutex жизненного цикла секретов
    (§14): создание/удаление аккаунта, запись/переключение/удаление секретов,
    критическая секция ротации (Credential Manager + SQLite) и reconciler.
    **Во время сетевого запроса `lifecycle_lock` не удерживается.**
  - **Порядок захвата:** `account_op[account_id]` → `lifecycle_lock`. Обратный
    порядок (взять `account_op`, удерживая `lifecycle_lock`) запрещён. Одна
    операция держит не более одного `account_op`; при необходимости двух
    аккаунтов (сейчас таких операций нет) — захват в порядке возрастания
    `account_id`. Reconciler берёт только `lifecycle_lock` и никогда не
    захватывает `account_op`. Создание нового аккаунта берёт только
    `lifecycle_lock` (id ещё не опубликован, конкурирующих операций по нему
    нет).
  - Следствие порядка: refresh, уже начавшийся для аккаунта, не может
    пересечься с его удалением или повторной авторизацией — они ждут
    `account_op`; удаление, начавшееся раньше, завершается до захвата
    `account_op` следующим refresh. Взаимная блокировка исключена, т. к.
    граф ожиданий ацикличен (только `account_op → lifecycle_lock`).
  - Мультиресурсность Microsoft (§10): один `account_op[account_id]` на все
    ресурсы `OutlookExchange`/`Graph`; запросы к refresh token выполняются
    последовательно, вложенных `account_op` и удержания `lifecycle_lock` на
    время сети нет.
- Запас свежести access token — 120 с; иначе refresh.
- **Ротация — вариант A (новый ключ + переключаемая ссылка в SQLite).**
  Рассмотрены два варианта: A — новый секрет под новым уникальным ключом,
  активная ссылка в SQLite переключается одной транзакцией, старый ключ
  удаляется после; B — запись поверх того же ключа. Выбран A: в B при сбое
  SQLite старый refresh token уже затёрт безвозвратно, а reconciler не может
  восстановить согласованность без владения состоянием SQLite; в A в любой
  момент ровно один секрет является активным по SQLite, остальные —
  неиспользуемые версии, которые безопасно удаляет reconciler (§14). Цена —
  кратковременно лишняя запись в Credential Manager до очистки.

  Порядок refresh и ротации (одинаково для refresh по сроку и при повторной
  интерактивной авторизации; альтернативная схема, если бы `lifecycle_lock`
  удерживался на сетевой запрос, отклонена: она блокирует Credential Manager
  всех аккаунтов на время сети и не защищает от удаления аккаунта, т. к.
  удаление по-прежнему должно ждать `account_op`):
  0. Захватить `account_op[account_id]` (ожидание отменяемо; если отменено —
     операция не началась, лок не удерживается). Перечитать строку аккаунта и
     активный `oauth_secret_ref`/`oauth_secret_version`. Если строки нет или
     `auth_kind <> 'oauth2'`/`oauth_status <> 'active'` — выйти без сетевого
     запроса и без записи секрета. Прочитать `K_old` по `oauth_secret_ref`.
  1. **Сеть без `lifecycle_lock`** (но под `account_op`): запрос refresh во
     внешний HTTP-клиент с таймаутом. Пока идёт запрос, удаление/повторная
     авторизация этого аккаунта ждут на `account_op`; другие аккаунты не
     блокируются.
  2. После ответа провайдера (если вернулся новый refresh token) — **неотменяемая
     фаза сохранения результата** (см. «Отмена задачи» ниже): владение
     `account_op` передаётся задаче сохранения, затем захватывается
     `lifecycle_lock`, **не отпуская `account_op`**:
     a. Повторно прочитать строку аккаунта из SQLite. **Если аккаунт исчез**
        (удалён; теоретически возможно при обходе порядка блокировок или
        внешнем изменении БД) — ничего не писать в Credential Manager и SQLite,
        **не возвращать access token**, очистить кэш `(account_id, resource)`,
        вернуть `NotFound`/«аккаунт удалён». Секрет провайдера, если он выдал
        новый refresh token, считается невостребованным; локальные ключи
        `rustmail-oauth:{id}:*` удалит/уже удалил reconciler или удаление
        аккаунта (по §14 ключи без строки — сироты).
     b. Если строка есть, но `oauth_secret_ref`/`oauth_secret_version` или
        `oauth_status` изменились по сравнению с шагом 0 (например, успела
        пройти другая операция с тем же аккаунтом при потере блокировки или
        повторной авторизации) — результат устаревшего refresh **отбросить**,
        `K_new` не писать, access token не возвращать; перечитать актуальный
        секрет и выполнить не более одного ограниченного повтора refresh (или
        вернуть конфликт/`reauth_required`), не перезаписывая более новую
        активную версию.
     c. Вычислить `v_new = oauth_secret_version + 1`, `K_new =
        rustmail-oauth:{account_id}:v{v_new}`; записать новый секрет в
        Credential Manager под **новым** ключом `K_new`. Старый ключ не
        затрагивается. Ошибка записи → обновление считается неуспешным
        (`OAuthError::Storage`), переключения нет, нового access token
        вызывающему нет, старый секрет и `oauth_secret_ref` не меняются.
     d. Одной SQLite-транзакцией (условный `UPDATE`, CAS по ожидаемой строке):
        ```sql
        UPDATE accounts
           SET oauth_secret_ref = :k_new,
               oauth_secret_version = :v_new,
               oauth_status = 'active',
               oauth_scopes = :scopes,
               oauth_token_updated_at = :now
         WHERE id = :account_id
           AND auth_kind = 'oauth2'
           AND oauth_secret_ref = :k_old
           AND oauth_secret_version = :v_old;
        ```
        - Ошибка SQLite → активной остаётся прежняя ссылка (`K_old`); `K_new` —
          неактивная сирота, не читается никогда, удаляется reconciler (или
          попыткой очистки сразу); обновление неуспешно (`OAuthError::Storage`),
          access token не отдаётся.
        - **`rows_affected = 0`** (аккаунт удалён между проверкой шага a и
          `UPDATE`, либо ссылка/версия изменились): транзакция откатывается,
          `K_new` удаляется как сирота в той же критической секции (best-effort;
          иначе reconciler), access token **не возвращается**, кэш очищается;
          перечитать строку: нет — `NotFound`, есть с другой версией — результат
          устарел (как шаг b). Повторять `UPDATE` вслепую запрещено.
        - `rows_affected = 1` → коммит; только после коммита новый access token
          может быть выдан вызывающему и положен в кэш.
     e. Старый ключ `K_old` удаляется best-effort в той же критической секции
        (`lifecycle_lock`). Сбой удаления не отменяет уже состоявшееся
        обновление: `K_old` остаётся неактивной сиротой и удаляется reconciler.
  3. Отпустить `lifecycle_lock`, затем `account_op` (в обратном порядке).

  **Почему нельзя вернуть access token после обнаружения удалённого
  аккаунта.** Удаление аккаунта уже удалило строку SQLite и локальные секреты;
  выданный access token относился бы к несуществующему аккаунту, мог бы быть
  положен в кэш или использован фоновой задачей для записи данных «воскресшего»
  аккаунта, а refresh token остался бы вне учёта (не отозван и не удалён).
  Поэтому при исчезновении строки/`rows_affected = 0` результат refresh
  уничтожается, кэш `(account_id, resource)` очищается, возвращается ошибка
  «аккаунт удалён»; удалённый аккаунт не может получить новый access token.

  **Отмена задачи (cancellation) после получения нового refresh token (v0.7).**
  Принципиальный риск тот же, что при аварии процесса: если провайдер уже
  выдал новый refresh token `K_new` и инвалидировал `K_old`, а future
  отменяемой async-задачи уничтожается до записи `K_new`, результат ответа
  теряется и действительность `K_old` неизвестна. Поэтому refresh разделён на
  две фазы:

  - **До получения ответа провайдера** (ожидание `account_op`, сам HTTP-запрос)
    — фаза отменяема. При отмене future уничтожается, guard `account_op`
    освобождается автоматически, в Credential Manager и SQLite ничего не
    записано. Если запрос уже ушёл к провайдеру и отмена произошла во время
    ожидания ответа, возможен сетевой таймаут на стороне провайдера; это тот же
    случай, что «авария до получения ответа» в таблице ниже.
  - **После получения ответа, содержащего новый refresh token**, — сохранение
    `K_new` и переключение ссылки становятся **неотменяемой фазой относительно
    обычной отмены пользовательской операции**. Реализация: задача refresh
    после разбора ответа `tokio::spawn`-ит отдельную задачу сохранения и
    передаёт ей **владение** `account_op` (`OwnedMutexGuard`) и результат
    провайдера (токены, scopes, `v_old`/`K_old`); исходная (UI/IPC) задача
    просто завершается с «операция сохранения запущена» или дожидается
    результата, но её отмена (drop future) больше не уничтожает ни `account_op`,
    ни `K_new`. Задача сохранения выполняет шаги 2a–2e целиком: повторное
    чтение строки → `lifecycle_lock` → запись `K_new` в Credential Manager →
    условный `UPDATE` → коммит → удаление `K_old` (best-effort) → освобождение
    `lifecycle_lock`, затем `account_op`. Порядок захвата остаётся строгим:
    `account_op → lifecycle_lock`, `lifecycle_lock` в сети не удерживается.
    Задачу сохранения не прерывает отмена UI-запроса; она доводится до конца
    или до ошибки (тогда действуют правила `rows_affected = 0`/ошибки SQLite
    выше, `K_new` — сирота, access token не выдаётся).
  - **Полное завершение процесса** (kill, отключение питания) между ответом
    провайдера и локальной записью `K_new` этой моделью не защищается и
    остаётся сценарием v0.6: `K_old` локально активен, его действительность у
    провайдера неизвестна, следующий refresh может получить `invalid_grant` и
    привести к `reauth_required` (таблица ниже). Обещать сохранение токена при
    таком завершении невозможно.

  Поведение по точкам отмены:

  | Точка отмены | Что происходит | Итог |
  |---|---|---|
  | До HTTP-запроса (ожидание `account_op`, чтение строки, чтение `K_old`) | future уничтожается, guard освобождается | ничего не записано, `K_old` не тронут |
  | Во время HTTP-запроса | запрос прерывается; ответа с новым refresh token нет | как «авария до получения ответа»: повтор с `K_old`; при таймауте возможен `invalid_grant` → `reauth_required` |
  | После получения ответа с новым refresh token, до записи `K_new` | операция уже в неотменяемой фазе (отдельная задача с владением `account_op`); отмена UI-запроса её не прерывает | `K_new` сохраняется по шагам 2a–2e; при успехе access token кладётся в кэш `(account_id, resource)` до освобождения `account_op` и публикуется в `RefreshOutcome`; отменённый вызывающий ничего не получает, следующий запрос берёт токен из кэша |
  | После записи `K_new`, до коммита SQLite | задача сохранения доводится до конца; при ошибке SQLite/`rows_affected = 0` — откат, `K_new` удаляется как сирота, access token не выдаётся | активный `K_old` (или новая версия), сирота убирается reconciler; ошибка публикуется в `RefreshOutcome` |
  | После коммита SQLite, до удаления `K_old` | задача сохранения доводится до конца; сбой удаления `K_old` не отменяет ротацию | активный `K_new`; `K_old` — сирота для reconciler; access token выдан и лежит в кэше |

  Уже выданный вызывающему access token при отмене не кэшируется, если коммит
  не завершён. Критическая секция под `lifecycle_lock` не содержит сетевых
  ожиданий (SQLite-транзакция и синхронные вызовы Credential Manager
  выполняются до конца).

  **Контракт результата фоновой задачи сохранения (v0.8).** Задача сохранения
  живёт независимо от исходного IPC-вызова; её первичный результат — `K_new`,
  переключённый в SQLite (шаги 2a–2e), а не доставка access token
  вызывающему. Внутри TokenManager результат публикуется в per-account
  (per-resource) ячейке `RefreshOutcome { account_id, resource, result:
  Ok(token_meta) | Err(code) }` с уведомлением ожидающих (`watch`/oneshot).

  - **Исходный IPC-вызов отменён после передачи `account_op`:** future
    вызывающего уничтожен, результат ему не доставляется; задача сохранения
    продолжает шаги 2a–2e и при успехе сама кладёт access token в кэш
    `(account_id, resource)` с `expires_at` и публикует `RefreshOutcome::Ok`.
    Отмена пользовательского запроса не уничтожает ни `K_new`, ни результат
    провайдера до завершения задачи сохранения или ошибки сохранения.
  - **Кто получает результат:** живой вызывающий, ожидающий этот refresh,
    получает `Ok(access_token)` только после коммита `rows_affected = 1`; при
    отмене — никто (результат доступен через кэш и `RefreshOutcome`). Других
    адресатов нет; кэш и `RefreshOutcome` — общие для всех вызовов
    TokenManager.
  - **Кто и когда кладёт access token в кэш:** только задача сохранения, после
    коммита SQLite и **до** освобождения `account_op` (порядок: коммит →
    запись в кэш → `RefreshOutcome::Ok` → удаление `K_old` best-effort →
    освобождение `lifecycle_lock` и `account_op`). При ошибке/`rows_affected =
    0`/удалённом аккаунте запись `(account_id, resource)` из кэша очищается,
    токен не кэшируется и не выдаётся.
  - **Следующий запрос после отменённого вызывающего:** ждёт `account_op`
    (его ещё удерживает задача сохранения), затем перечитывает кэш. При
    успешном сохранении — получает свежий access token из кэша без второго
    сетевого refresh. Если в кэше токена нет (ошибка сохранения), выполняет
    обычный refresh с шага 0 по актуальному состоянию SQLite: после успешного
    коммита читает `K_new` по новому `oauth_secret_ref`; после ошибки SQLite/
    `rows_affected = 0` — `K_old` (или получает `NotFound`/`reauth_required`).
  - **Ошибка фоновой задачи:** живой вызывающий получает `Err(code)`; если
    вызывающего уже нет — код фиксируется в `RefreshOutcome` и в памяти (без
    секретов) для диагностики. Ошибка не «зависает»: следующий запрос не
    находит валидного токена в кэше и запускает новый refresh с шага 0;
    `Storage` (сбой Credential Manager/SQLite) → активен `K_old`, повтор с
    `K_old` может дать `invalid_grant` → `reauth_required`; `rows_affected = 0`
    или исчезнувшая строка → `NotFound`, кэш очищен.
  - **Успех без доступного вызывающему результата:** возможен (IPC отменён) и
    безопасен: `K_new` активен в SQLite/Credential Manager, токен лежит в
    кэше, `RefreshOutcome = Ok`. Следующий запрос возьмёт токен из кэша; если
    он не понадобится до истечения `expires_at`, запись просто вытесняется из
    кэша — потерь нет, при следующей необходимости refresh пойдёт с `K_new`.
  - **Microsoft (несколько ресурсов):** `account_op` один на аккаунт; задача
    сохранения после коммита кладёт access token в кэш и `RefreshOutcome` по
    паре `(account_id, resource)` полученного токена; запросы другого ресурса
    ждут `account_op` и после его освобождения либо берут свой токен из кэша,
    либо выполняют refresh (ротация refresh token — одна на аккаунт).

  **Если аккаунт исчез между началом операции и SQL `UPDATE`.** Это ловится
  дважды: перечитыванием строки под `lifecycle_lock` (шаг 2a) и условным
  `UPDATE ... WHERE id = ... AND oauth_secret_ref = ... AND
  oauth_secret_version = ...` (шаг 2d). В обоих случаях: не писать/удалить
  `K_new`, не возвращать access token, вернуть `NotFound` (или ошибку
  «аккаунт удалён/изменён»), очистить кэш. `K_old` к этому моменту уже удалён
  удалением аккаунта (§14) — повторно его не трогать по устаревшему значению.

  **Удаление и повторная авторизация** также захватывают сначала
  `account_op[account_id]`, затем `lifecycle_lock` (§14): удаление не может
  пройти, пока refresh в сети; refresh, начавшийся после удаления, не находит
  строку на шаге 0. Повторная авторизация (интерактивный вход) после получения
  нового refresh token сохраняет его по тому же протоколу шагов 2a–2e под
  `account_op` → `lifecycle_lock`; если аккаунт удалён во время входа,
  результат входа отбрасывается и секрет не пишется.
  4. Если провайдер не вернул новый refresh token — `K_new` не создаётся,
     действующий ключ и ссылка не меняются.
  5. Если refresh вернул `invalid_grant`, а предыдущая ротация сорвалась на шаге
     2 (провайдер уже отозвал `K_old`, но RustMail не успел переключиться), это
     честно приводит к `reauth_required`; «успех» не выдумывается.
- **Восстановление после сбоя ротации: локальная БД vs состояние у
  провайдера.** Важно разделять (а) состояние, **известное локальной БД**
  (`oauth_secret_ref`, версия, статус, содержимое Credential Manager), и
  (б) **фактическое состояние refresh token у провайдера**, которое может уже
  не совпадать с локальным. Провайдер вправе выдать новый refresh token и
  инвалидировать старый **до** того, как RustMail сохранит `K_new`; гарантии,
  что старый токен остаётся пригодным после ответа провайдера, нет.

  | Сбой / точка | Локально: активный секрет по SQLite | Локально: судьба K_new / K_old | У провайдера: фактическое состояние | Что делает RustMail после запуска |
  |---|---|---|---|---|
  | Авария **до** отправки refresh-запроса (или до получения ответа) | `K_old` | ничего не создано; `K_old` не тронут | старый refresh token, скорее всего, ещё действителен (не гарантируется при сетевом таймауте: запрос мог дойти) | Повтор refresh с `K_old`; при `invalid_grant` — `reauth_required` |
  | **Провайдер успешно вернул новый refresh token, приложение завершилось до записи `K_new` в Credential Manager** | `K_old` (локально ничего не знает о новом) | `K_new` не записан; `K_old` на месте, но мог быть инвалидирован провайдером | новый refresh token выдан провайдером; действительность `K_old` **неизвестна** (может быть уже отозван/заменён) | Повтор refresh с `K_old`: возможен успех, но возможен `invalid_grant`; при `invalid_grant` — `reauth_required` и повторная интерактивная авторизация. Автоматически восстановить новый refresh token нельзя — он не был сохранён до аварии; обещать сохранение токена при аварии между ответом провайдера и локальной записью невозможно |
  | **Отмена (cancellation) до HTTP-запроса или во время HTTP-запроса** (v0.7) | `K_old` | ничего не создано; `K_old` не тронут; `account_op` освобождён | ответа с новым refresh token не было; при отмене во время запроса возможен таймаут на стороне провайдера | Повтор refresh с `K_old`; при `invalid_grant` — `reauth_required` |
  | **Отмена UI-запроса после получения ответа с новым refresh token, до записи `K_new` в Credential Manager** (v0.7) | `K_old` до переключения; владение `account_op` передано задаче сохранения | неотменяемая фаза: отмена UI-запроса не уничтожает `K_new`; сохранение доводится по шагам 2a–2e | новый refresh token выдан; `K_old` мог быть инвалидирован | После завершения задачи сохранения активен `K_new` (или `K_old` при ошибке/`rows_affected = 0`, `K_new` — сирота); при полном kill процесса до записи `K_new` — сценарий строки выше (`K_old`, действительность неизвестна, возможен `reauth_required`) |
  | После записи `K_new`, до коммита SQLite | `K_old` | `K_new` — неактивная сирота (reconciler удалит); `K_old` не тронут | новый refresh token выдан; действительность `K_old` неизвестна | refresh не выдан; повтор с `K_old`: возможен успех или `invalid_grant` → `reauth_required` |
  | После коммита SQLite, до удаления `K_old` | `K_new` | `K_old` — сирота (reconciler удалит) | активен `K_new`; `K_old`, если был заменён, недействителен | обновление успешно (access token выдан) |
  | Сбой удаления `K_old` | `K_new` | `K_old` остаётся сиротой, reconciler повторит | активен `K_new` | обновление успешно, данные SQLite не затронуты |
  | Аварийное завершение между любыми шагами | значение `oauth_secret_ref` после последнего коммита | все ключи `rustmail-oauth:{id}:v*`, кроме активного, — сироты | может опережать локальное состояние (см. строки выше) | чтение всегда идёт по `oauth_secret_ref`; активным локально остаётся ровно один секрет; при `invalid_grant` — `reauth_required` |

  **Сценарий-минимум для тестов (обязательно):** провайдер (мок) вернул новый
  refresh token и инвалидировал старый; приложение аварийно завершилось до
  записи `K_new` в Credential Manager; после перезапуска локально активен
  `K_old`, следующий refresh получает `invalid_grant` → статус
  `reauth_required`, приложение предлагает «Войти заново» и не выдаёт access
  token. Утверждение «старый токен гарантированно пригоден до записи `K_new`»
  из v0.5 удалено как недостоверное.

  **Сценарий-минимум для тестов отмены (v0.7):** (1) отмена до HTTP-запроса и
  во время HTTP-запроса — ничего не записано, `account_op` освобождён;
  (2) ответ провайдера с новым refresh token получен, UI-запрос отменён до
  записи `K_new` — задача сохранения доводит шаги 2a–2e, `K_new` записан и
  активен, `K_old` удалён; (3) то же, но отмена после записи `K_new` до
  коммита SQLite — при успехе `K_new` активен, при `rows_affected = 0` `K_new`
  удалён, access token не выдан; (4) отмена после коммита до удаления `K_old`
  — активен `K_new`, `K_old` удаляется/reconciler; (5) полный kill процесса
  до записи `K_new` — сценарий v0.6 (`K_old`, неизвестная действительность,
  возможен `reauth_required`).

- **Запрет удаления активного refresh token до согласования в SQLite.**
  Активный секрет удаляется только: после удаления строки аккаунта из SQLite
  (§14), после переключения `oauth_secret_ref` на новый ключ (шаг 3 выше) или
  reconciler — и то только если ключ не равен `oauth_secret_ref` какой-либо
  строки и не является парольным секретом. Неактивные версии
  (`rustmail-oauth:{id}:v*` при другом `oauth_secret_ref`) не читаются и
  удаляются reconciler как сироты — это часть варианта A, а не удаление
  действующего токена.
- Отзыв разрешения пользователем: refresh вернул `invalid_grant` → статус
  `reauth_required`, фоновые попытки прекращаются, UI предлагает «Войти заново»;
  активный секрет при этом не удаляется (его удалит только удаление аккаунта
  или замена при повторном входе).
- Временные сетевые ошибки/таймауты/`429`/`5xx` — статус не меняется, повтор с
  backoff.

## 13. Ошибки и повторная авторизация

Классификация (не сводить всё к `ReauthRequired`):

| Категория | Примеры | Повтор | Интерактивный вход | Причина | Действие пользователю |
|---|---|---|---|---|---|
| `invalid_grant` / отозван или истёк refresh token | `invalid_grant`, истёкший Testing-refresh token Google | нет | да | аккаунт/согласие | статус `reauth_required`, «Войти заново» |
| `interaction_required` | требуется вход/согласие | нет | да | политика/сессия | «Войти заново» |
| `consent_required` | не выдано согласие на scope | нет | да | согласие | повторный вход с согласием |
| `admin_consent_required` | `AADSTS65001`/tenant-политика | нет | нет | администратор организации | «Обратитесь к администратору организации» |
| `invalid_client` / `unauthorized_client` | неверный client_id, тип клиента, redirect | нет | нет | конфигурация приложения | ошибка настройки OAuth-клиента, не «войти заново» |
| tenant/account policy restrictions | `AADSTS53000x`, условный доступ, personal запрещён в tenant | нет | нет | политика организации | сообщение о политике |
| `access_denied` | пользователь отказал на экране согласия | нет | по желанию | пользователь | «Вход отменён» |
| отмена пользователем в RustMail | закрыто окно ожидания | нет | — | пользователь | тихо/«Вход отменён» |
| сеть / таймаут | DNS, TLS, обрыв | да, с backoff | нет | сеть | «Нет соединения», статус не меняется |
| HTTP 429 | rate limit | да, `Retry-After`/backoff | нет | лимит | временно, статус не меняется |
| HTTP 5xx | ошибка провайдера | да, backoff | нет | провайдер | временно, статус не меняется |
| `storage_failure` | Credential Manager/SQLite | ограниченно | нет | диск/ОС | «Не удалось сохранить данные входа» |

Повторная интерактивная авторизация предлагается только для строк с
«интерактивный вход: да»; ошибки конфигурации, политики организации и хранилища
ею не лечатся.

Связь `storage_failure` с ротацией (§12): если провайдер уже выдал новый
refresh token, а RustMail не смог сохранить его (Credential Manager или SQLite)
или завершился аварийно до записи `K_new`, локально активным остаётся `K_old`,
но его действительность у провайдера **неизвестна**. Пользователю показывается
ошибка сохранения (или при следующем запуске — состояние по фактическому
ответу провайдера), а не «сессия истекла». Следующее обновление с `K_old`
может как сработать, так и честно получить `invalid_grant` и перевести аккаунт
в `reauth_required` (с предложением «Войти заново»); это не маскируется и не
объявляется успехом, а `K_new`, если он успел записаться, остаётся неактивной
сиротой до очистки reconciler (§14). Гарантии сохранения refresh token при
аварии между ответом провайдера и локальной записью нет.

## 14. Жизненный цикл аккаунта: SQLite и Credential Manager

SQLite и Windows Credential Manager не имеют общей транзакции; атомарности между
ними нет.

**Общая блокировка жизненного цикла секретов (v0.5, согласована с
per-account mutex в v0.6).** В v0.4 между записью секрета при создании
аккаунта и вставкой строки SQLite (и аналогично между записью нового секрета
ротации и переключением ссылки) мог проходить проход reconciler, видеть секрет
без владельца и удалять его. Решение — **одна общая блокировка на процесс**:
`Arc<tokio::sync::Mutex<()>>` в общем реестре сервисов `rustmail-core` (тот же
экземпляр передаётся в `AccountService`, `TokenManager` и Reconciler; не
локальная переменная и не отдельный мьютекс на вызов — IPC-команды Tauri
выполняются параллельно на разных потоках). Она — **`lifecycle_lock`** из
модели блокировок §12.1: всегда второй уровень, после
`account_op[account_id]`. Под ней целиком выполняются:

- создание аккаунта — от записи секрета в Credential Manager до коммита
  SQLite-строки (и компенсации при ошибке), как OAuth-, так и существующее
  парольное (`rustmail:{id}`, при необходимости `rustmail-smtp:{id}`);
- удаление аккаунта — от чтения ссылок до удаления секретов после коммита
  удаления строки; перед этим операция захватывает `account_op[account_id]`;
- ротация/повторная авторизация OAuth — критическая секция §12: запись `K_new`
  → SQLite-переключение `oauth_secret_ref` → удаление `K_old`; при этом
  `account_op[account_id]` удерживается с начала операции, включая сеть. После
  ответа провайдера с новым refresh token операция переходит в неотменяемую
  фазу сохранения (§12): владение `account_op` передаётся отдельной задаче
  сохранения, которая доводит шаги 2a–2e под `lifecycle_lock` до конца; отмена
  UI-запроса не прерывает сохранение `K_new` и не освобождает `lifecycle_lock`
  раньше времени. Полное завершение процесса в этой фазе не защищается — тогда
  действует сценарий v0.6 (действительность `K_old` неизвестна);
- каждый проход reconciler целиком — снимок SQLite → перечисление Credential
  Manager → удаление кандидатов.

Блокировка **не** удерживается во время интерактивного входа в браузере и
сетевого обмена/refresh в HTTP: она захватывается только после получения
токенов, на время операций с Credential Manager и SQLite. Все записи и
удаления секретов учётных данных в приложении идут через эту блокировку; ключи
наших семейств не изменяет никто, кроме RustMail (один процесс). Следствия:
reconciler не может наблюдать секрет «записан, но строки ещё нет»; создание,
удаление и ротация не могут потерять секрет из-за одновременной сверки.
Аварийное завершение процесса внутри критической секции блокировку снимает
сам факт завершения; оставшиеся сироты убирает следующий запуск reconciler.
Оставшееся простое состояние незавершённого создания — та же
последовательность «секрет → строка»: если строка не появилась, секрет —
сирота; промежуточного статуса аккаунта не нужно.

**Допустимые промежуточные состояния и их восстановление:**

| Операция и точка | Локальное состояние | Допустимо? | Восстановление |
|---|---|---|---|
| Создание: секрет записан, строки SQLite ещё нет; параллельно запустился reconciler | секрет `rustmail-oauth:{new_id}:v1` (или пароль/`smtp`) без строки | Да, только как кратковременное состояние под `lifecycle_lock`: reconciler ждёт блокировку | Создание под блокировкой коммитит строку; reconciler после освобождения видит живой ключ и не удаляет его. Если создание упало и компенсация не удалила ключ (или процесс завершился) — ключ остаётся сиротой без строки и удаляется reconciler при следующем запуске (аккаунт никогда не был виден пользователю) |
| Создание: авария после записи секрета до вставки строки | секрет без строки | Да | Следующий запуск: reconciler удаляет доказанную сироту; действующих секретов других аккаунтов это не затрагивает |
| Удаление: строка SQLite удалена, приложение завершилось до удаления секрета | строка отсутствует, секрет (активный и/или неактивные версии) остался | Да | Следующий запуск reconciler: строки нет → ключи семейств этого аккаунта — доказанные сироты, удаляются; никакой действующий секрет другого аккаунта не удаляется (сопоставление точное по ключу и владельцу) |
| Удаление: строка ещё есть, секрет уже нельзя использовать? | строка есть | Секрет **не** удаляется, пока строка существует (даже при `reauth_required`) | Удаление секрета только после коммита удаления строки или при переключении ссылки; ошибка удаления секрета не откатывает удаление аккаунта и повторяется reconciler |

Reconciler не захватывает `account_op` и не ждёт его: он работает только под
`lifecycle_lock`, поэтому не может взаимоблокироваться с refresh/удалением,
которые удерживают `account_op`, ожидая `lifecycle_lock`. Так как refresh не
держит `lifecycle_lock` в сети, reconciler не простаивает на время сетевых
запросов; захватив `lifecycle_lock`, он видит либо закоммиченную SQLite-ссылку
с уже записанным секретом, либо доказанную сироту.

**Создание (OAuth-аккаунт):**

1. Интерактивный поток, обмен кода, идентификация (без блокировки).
2. Под блокировкой жизненного цикла: запись refresh token в Credential Manager
   под новым уникальным ключом `rustmail-oauth:{new_id}:v1` (будущие
   `oauth_secret_version = 1`, `oauth_secret_ref =` этот ключ).
3. Вставка строки аккаунта в SQLite (одна транзакция: `accounts` с
   `oauth_secret_ref`, `oauth_secret_version = 1`, `oauth_status = 'active'` +
   при необходимости настройки).
4. Если вставка не удалась — компенсация под той же блокировкой: удалить
   запись `rustmail-oauth:{new_id}:v1` из Credential Manager (при сбое
   компенсации она останется сиротой и будет убрана при следующей сверке, п.
   ниже). До успешного шага 3 аккаунт нигде не виден, а секрет осиротевший;
   это не противоречит запрету §12 удалять refresh token до согласования
   состояния в SQLite: согласовывать нечего, строки аккаунта нет. Гонки со
   сверкой нет: она ждёт освобождения блокировки и увидит строку. Сбой
   удаления сиротского секрета ставит его в очередь `oauth_secret_deletions`.

**Несколько Google-аккаунтов:** ограничения «один OAuth-аккаунт» нет. Каждый
новый проверенный `(oauth_provider, oauth_subject)` вставляет отдельную строку
`accounts`; разные `sub` сосуществуют одновременно. Повторное подключение уже
привязанного `sub` — переавторизация (§12): обновляются токены и метаданные той
же строки, дубликат не создаётся, остальные аккаунты и их секреты не
затрагиваются. Ошибка/отмена/отказ нового подключения не меняют существующие
строки. Колонка `accounts.email` уникальна: если email нового Google-аккаунта
совпадает с уже существующим аккаунтом, вставка отклоняется
(`CoreError::Integrity`), новая строка не создаётся, сиротский секрет
удаляется.

**Обновление refresh token** — только Credential Manager и SQLite по варианту A
§12: новый секрет пишется под новым ключом `rustmail-oauth:{id}:v{v+1}`, затем
одной SQLite-транзакцией переключается `oauth_secret_ref` и метаданные
(`oauth_status = 'active'`, `oauth_scopes`, `oauth_token_updated_at`), только
после этого выдаётся access token, затем удаляется старый ключ. Старый
refresh token не удаляется до успешного переключения в SQLite; неактивные
версии ключей удаляются только reconciler после переключения.

Парольные аккаунты (`auth_kind = 'password'`) этот жизненный цикл не затрагивает:
их `secret_ref`/`smtp_secret_ref`, вход по паролю и отправка продолжают работать
без регрессий (§0, §9); их создание/удаление подчиняются той же общей
блокировке.

**Удаление:** порядок захвата — `account_op[account_id]` → `lifecycle_lock`
(§12.1); удаление ждёт завершения уже начатого refresh этого аккаунта
(включая неотменяемую фазу сохранения `K_new`, которой передано владение
`account_op`) и блокирует новый refresh до своего завершения. Так исключён
сценарий «refresh начался → аккаунт удалён → провайдер вернул новый токен →
запись в удалённую строку»: удаление получает `account_op` только после того,
как задача сохранения завершила шаги 2a–2e и отпустила лок; а в шаге 2a задача
сохранения сама перечитывает строку и при её отсутствии ничего не пишет.

1. Захватить `account_op[account_id]`, затем `lifecycle_lock`. Прочитать
   `secret_ref`, `smtp_secret_ref`, `oauth_secret_ref`; удалить строку аккаунта
   из SQLite (каскады как сейчас).
2. В той же критической секции удалить из Credential Manager только секреты,
   принадлежавшие этому аккаунту по его типу: для `auth_kind = 'oauth2'` —
   активный ключ из `oauth_secret_ref` (неактивные версии
   `rustmail-oauth:{id}:v*` этого аккаунта, если остались, уберёт reconciler);
   для `auth_kind = 'password'` — `rustmail:{id}` и, если `smtp_secret_ref`
   задан, ровно ключ из `smtp_secret_ref` (`rustmail-smtp:{id}`). Семейства и
   записи других типов не затрагиваются. Для OAuth-аккаунта ключ
   `secret_ref` (заглушка) **не** передаётся в Credential Manager — см.
   блокирующее условие совместимости ниже.
3. Отпустить `lifecycle_lock`, затем `account_op`.
4. Опционально (вне блокировок) — попытка удалённого отзыва (§16); не
   блокирует удаление.

Если приложение завершилось между шагами 1 и 2 — строка удалена, активный
секрет остался без неё и будет удалён reconciler при следующем запуске (гонки
нет: процесса уже нет). Если удаление не смогло удалить секрет (ошибка
Credential Manager), удаление аккаунта уже состоялось, ошибка логируется и
повторяется reconciler; SQLite-строка не восстанавливается.

**Блокирующее условие: совместимость заглушки `accounts.secret_ref` для OAuth
не доказана текущим кодом (v0.6).** Проверены все места чтения, записи,
проверки и использования `accounts.secret_ref` в текущей кодовой базе:

- `services/accounts.rs` — формирование `rustmail:{id}` при создании (`:226`),
  чтение для проверки/обновления папок (`refresh_mailboxes`), удаление секрета
  по `secret_ref` при удалении аккаунта, компенсация при откате вставки,
  `smtp_secret_ref` (`:97`); `AccountView` не отдаёт `secret_ref` наружу
  (`:555` — тест на отсутствие в JSON).
- `services/sync.rs:165`, `:802`, `:857` — `SecretStore::get(&account.secret_ref)`
  и проверка наличия пароля для IMAP-соединения и установки флагов.
- `services/idle_watcher.rs:208` — `secrets.get(&account.secret_ref)` для
  IDLE-подключения.
- `services/drafts.rs:298` — `secrets.get(&account.secret_ref)` при отправке
  черновика.
- `services/mail_send.rs:386` — `secrets.get(&account.secret_ref)` при
  сохранении отправленного письма; `smtp_secret_ref` используется отдельно.
- `adapters/sqlite/accounts.rs` — `ACCOUNT_COLUMNS` включает `secret_ref`;
  SQL-запросов с условием `WHERE secret_ref = ...` нет.
- Проверок `auth_kind` в сервисах нет: **ни один** текущий читатель
  `secret_ref` не различает `auth_kind = 'password'` и `auth_kind = 'oauth2'`;
  все предполагают, что `secret_ref` — реальный ключ пароля в Credential
  Manager.

Следовательно, использовать заглушку в `accounts.secret_ref` для OAuth
**нельзя признать безопасным без изменения кода**: текущие чтения попытаются
найти пароль по заглушке, а удаление аккаунта/компенсация удалит запись
Credential Manager по значению `secret_ref` (при совпадении с чужим ключом —
вплоть до уничтожения действующего секрета). Поэтому до реализации OAuth
(и до миграции `0012`) обязательны:

1. Изменение всех перечисленных потребителей, чтобы они ветвились по
   `auth_kind` и для `oauth2` не обращались к `secret_ref` как к ключу
   Credential Manager; удаление OAuth-секретов — только по
   `oauth_secret_ref`/семейству `rustmail-oauth:{id}:v*`.
2. Выбор безопасной заглушки, не совпадающей ни с одним семейством ключей
   (`rustmail:`, `rustmail-smtp:`, `rustmail-oauth:`), например пустая строка
   или отдельный префикс `oauth2-managed:`.
3. Ограничения БД: SQLite не умеет добавить `CHECK` через `ALTER TABLE` —
   потребуется пересборка таблицы `accounts` в миграции `0012` с сохранением
   строк и каскадов, с `CHECK` вида: для `auth_kind = 'password'` —
   `secret_ref` соответствует `rustmail:{id}`; для `auth_kind = 'oauth2'` —
   `secret_ref` равен выбранной заглушке (и `oauth_secret_ref` NOT NULL при
   `oauth_status IS NOT NULL`). Точный вид ограничений фиксируется вместе с
   миграцией.

До выполнения п. 1–3 решение v0.5 о заглушке `secret_ref` считается
**неподтверждённым и блокирующим**; в §21 оно вынесено отдельным
блокирующим вопросом.

**Сверка (reconciler) при старте и после удаления:** перечисляются записи
Credential Manager (generic credentials, `CredEnumerateW`) по трём семействам
ключей. Фактические поля схемы (проверено по коду):

| Семейство ключа | Владелец в SQLite | Фактическое поле / источник ключа | Запись «живая», если… |
|---|---|---|---|
| `rustmail:{id}` | Пароль IMAP/входа | `accounts.secret_ref` (NOT NULL, `0001_init.sql`; формируется `services/accounts.rs:226` как `format!("rustmail:{id}")`) | существует строка `accounts` с `auth_kind = 'password'` и `secret_ref = 'rustmail:{id}'` |
| `rustmail-smtp:{id}` | Пароль SMTP (только у парольного аккаунта) | `accounts.smtp_secret_ref` (NULL допустим, `0007_smtp_settings.sql`; формируется `services/accounts.rs:97` как `rustmail-smtp:{account_id}`) | существует строка `accounts` с `auth_kind = 'password'` **и** `smtp_secret_ref = 'rustmail-smtp:{id}'` |
| `rustmail-oauth:{id}:v{n}` | Refresh token OAuth (активная или истёкшая версия) | `accounts.oauth_secret_ref` (NULL у парольных; проект `0012`, §15) | существует строка `accounts` с `id = {id}`, `auth_kind = 'oauth2'` **и** `oauth_secret_ref = 'rustmail-oauth:{id}:v{n}'` (точное совпадение ключа) |

Правила сопоставления и очистки:

- Семейство определяется **точным префиксом** ключа (`rustmail:`, `rustmail-smtp:`,
  `rustmail-oauth:`); записи с иным префиксом не трогаются. Для OAuth-ключа
  формат строгий: `rustmail-oauth:{id}:v{n}`, где `{n}` — целое ≥ 1; ключ
  семейства `rustmail-oauth:` иного вида (например, старый `rustmail-oauth:{id}`
  без версии или с нечисловым `n`) не совпадает ни с одной ссылкой
  `oauth_secret_ref` и потому считается сиротой (таких записей быть не должно:
  OAuth не реализован).
- Парольный аккаунт никогда не сопоставляется с семейством `rustmail-oauth:` и
  наоборот: для `rustmail-oauth:{id}:v{n}` требуется `auth_kind = 'oauth2'` и
  совпадение `oauth_secret_ref`, для `rustmail:{id}` — `auth_kind = 'password'`
  и совпадение `secret_ref`. Для OAuth-строки `secret_ref` — несекретная
  заглушка (не ключ Credential Manager, см. §14 и блокирующее условие
  совместимости); парольный секрет по ней не ищется **после** выполнения этого
  блокирующего условия (текущий код пока читает `secret_ref` без проверки
  `auth_kind`). Активный refresh token всегда ровно один — тот, на который указывает
  `oauth_secret_ref`; прочие версии `rustmail-oauth:{id}:v*` этого аккаунта
  (например, старый ключ после ротации, чьё удаление сорвалось) — сироты и
  удаляются, при этом сам активный ключ не затрагивается.
- `rustmail-smtp:{id}` сопоставляется только с `accounts.smtp_secret_ref` и
  только у аккаунта с `auth_kind = 'password'`: если поле `NULL`, указывает на
  другой ключ или аккаунт OAuth, запись осиротевшая. Удаление парольного
  секрета не затрагивает SMTP-секрет и наоборот.
- **Общая блокировка жизненного цикла:** reconciler выполняет весь проход
  (снимок SQLite → перечисление → удаление) под той же блокировкой, что
  создание, удаление и ротация. Поэтому он не может наблюдать секрет,
  записанный созданием или ротацией, до того как SQLite-ссылка закоммичена,
  и не может удалить секрет, который вот-вот станет активным.
- Очистка каждого семейства выполняется независимо: ошибка или отказ по одному
  семейству не блокирует и не расширяет очистку других.
- **Удалять только доказанных сирот:** сначала снимок SQLite (множество
  живых ключей по таблице выше), затем перечисление Credential Manager;
  кандидат на удаление — запись, для которой в снимке SQLite нет владельца.
  Если чтение SQLite не удалось — сверка ничего не удаляет (все семейства
  пропускаются). Если перечисление Credential Manager не удалось — удаления нет.
- **Ошибка Credential Manager не приводит к потере данных SQLite:** reconciler
  всегда read-only по отношению к SQLite (только `SELECT`; строки аккаунтов и
  их поля он не меняет и не удаляет). Ошибка удаления секрета не отменяет
  удаление аккаунта (аккаунт уже удалён из SQLite на шаге 1 «Удаления» выше),
  фиксируется в логе и повторяется при следующей сверке.
- **Повторная сверка после сбоя безопасна:** алгоритм детерминирован и не хранит
  промежуточного состояния. Неудалённая запись остаётся в Credential Manager и
  на следующем запуске снова определяется как сирота; удаление уже отсутствующей
  записи считается успехом (**[проверить]** код ошибки «элемент не найден» в
  Windows Credential API). Если приложение завершилось между записью секрета и
  вставкой строки SQLite (создание аккаунта) или между удалением строки и
  удалением секрета, запись становится сиротой и удаляется при сверке; пока
  строка существует — секрет не удаляется (в т. ч. при `reauth_required`).

Перечисление generic-credentials Windows (`CredEnumerateW`) потребует расширить
`windows-sys` features на этапе реализации — **[проверить]**. Гонка сверки с
созданием/ротацией закрыта общей блокировкой жизненного цикла секретов, поэтому
журнал «секрет записан до вставки» в БД не нужен. Промежуточный статус
аккаунта в БД для OAuth-потоков не вводим: строка появляется только после
успешной записи refresh token.

## 15. Целевая модель статуса и миграция

Миграции `0001`–`0011` заняты; следующая свободная — `0012` (перепроверить при
начале реализации). Миграция сейчас не создаётся.

Парольные аккаунты не являются OAuth-активными: `DEFAULT 'active'` некорректен.
Целевая модель — nullable `oauth_status`:

- `oauth_provider TEXT CHECK (oauth_provider IN ('google','microsoft'))`
- `oauth_status TEXT CHECK (oauth_status IN ('active','reauth_required'))`
- `oauth_subject TEXT` — стабильный id (`sub`/Graph `id`); ключ провайдерской
  идентичности вместе с `oauth_provider` (частичный уникальный индекс по
  `(oauth_provider, oauth_subject) WHERE auth_kind = 'oauth2'` — проект для `0012`)
- `oauth_tenant_id TEXT NULL` — **необязательное** поле tenant context Microsoft
  Entra (§10.3); NULL допустим и для Microsoft, и для Google; не входит в
  обязательные условия создания аккаунта и в `CHECK`
- `oauth_scopes TEXT` — фактически выданные scopes (диагностика)
- `oauth_token_updated_at INTEGER`
- `oauth_secret_ref TEXT NULL` — точный ключ Credential Manager активного
  refresh token: `rustmail-oauth:{id}:v{n}` (§12, §14); NULL у парольных
  аккаунтов. Чтение активного секрета идёт только по этому полю, никогда не по
  производному ключу
- `oauth_secret_version INTEGER NULL` — номер версии активного ключа (целое ≥ 1,
  совпадает с `n` в `oauth_secret_ref`; `v_new = oauth_secret_version + 1` при
  ротации); NULL у парольных аккаунтов
- `gmail_sync_state TEXT NULL CHECK (gmail_sync_state IN ('full_download','history_catchup'))`
  — фаза незавершённого Full Sync (§11.1); `NULL` — обычный режим; для
  не-Gmail аккаунтов — `NULL`
- `gmail_sync_gen INTEGER NULL` — поколение последнего начатого Full Sync
  (§11.1); `NULL` — Full Sync ещё не запускался; у не-Gmail аккаунтов — `NULL`
- `secret_ref` у `auth_kind = 'oauth2'` — несекретная заглушка (не ключ
  Credential Manager; активный refresh token адресуется полем
  `oauth_secret_ref`, §14); `smtp_secret_ref` у Microsoft OAuth-аккаунта —
  `NULL` (SMTP через XOAUTH2, §9). Точное значение заглушки и `CHECK` для него —
  проект для `0012`, **блокируется совместимостью с существующим кодом**
  (проверка §14: все текущие потребители `secret_ref` не различают
  `auth_kind`; заглушка не должна совпадать с семействами `rustmail:`/
  `rustmail-smtp:`/`rustmail-oauth:`; требуется пересборка `accounts` с CHECK
  в `0012` и ветвление потребителей по `auth_kind`).
- В `messages` (проект `0012`): `gmail_sync_gen INTEGER NULL` — поколение, в
  котором сервер подтвердил письмо (§11.1); добавляется
  `ALTER TABLE messages ADD COLUMN` (метаданные, без пересборки), плюс, при
  необходимости, частичный индекс `(account_id, gmail_sync_gen) WHERE
  gmail_sync_gen IS NOT NULL` **[проверить: план запроса удаления устаревших
  писем]**. Для IMAP-аккаунтов и писем, загруженных инкрементально, значение
  остаётся `NULL`.

Согласованность (`CHECK` на уровне таблицы, пересборка таблицы по образцу `0002`;
для `oauth_secret_ref` допустимы и пустая строка-заглушка `secret_ref`, и
`NULL`). В v0.7 матрица приведена к полной — запрещены оба ошибочных сочетания
(`kind = 'gmail'` с `oauth_provider = 'microsoft'` и `oauth_provider = 'google'`
с `kind = 'imap'`), а не только одно:

- `auth_kind = 'password'` → все `oauth_*` IS NULL, включая `oauth_provider`,
  `oauth_status`, `oauth_subject`, `oauth_secret_ref`, `oauth_secret_version`,
  `oauth_tenant_id`, `oauth_scopes`, `oauth_token_updated_at`; `secret_ref` —
  ключ семейства `rustmail:{id}` (не заглушка); `smtp_secret_ref` при
  `smtp_auth = 'password'` — `rustmail-smtp:{id}` (как в `0007`);
- `auth_kind = 'oauth2'` → `kind IN ('gmail','imap')` и
  `oauth_provider IS NOT NULL AND oauth_status IS NOT NULL
  AND oauth_subject IS NOT NULL AND oauth_secret_ref IS NOT NULL AND
  oauth_secret_version IS NOT NULL`; `oauth_tenant_id` остаётся nullable;
  `oauth_token_updated_at`/`oauth_scopes` заполняются после обмена/refresh;
  `secret_ref` — выбранная безопасная заглушка (не `rustmail:*`, не
  `rustmail-smtp:*`, не `rustmail-oauth:*`), точное значение и CHECK
  фиксируются в `0012` после выполнения блокирующего условия §14;
- OAuth + провайдер ↔ `kind` (в обе стороны):
  `(auth_kind = 'oauth2' AND oauth_provider = 'google')` ⇔
  `(auth_kind = 'oauth2' AND kind = 'gmail')`;
  `(auth_kind = 'oauth2' AND oauth_provider = 'microsoft')` ⇔
  `(auth_kind = 'oauth2' AND kind = 'imap')`. То есть Google OAuth-аккаунт
  обязан быть `kind = 'gmail'`, Microsoft OAuth-аккаунт — `kind = 'imap'`;
  сочетание `oauth_provider = 'google'` с `kind = 'imap'` запрещено;
- для Microsoft OAuth (`auth_kind = 'oauth2' AND oauth_provider = 'microsoft'`)
  `smtp_secret_ref IS NULL` (SMTP через XOAUTH2); `smtp_auth` не используется;
- для Google OAuth `smtp_secret_ref` — `NULL` (отправка через Gmail REST
  `messages.send`, §9);
- `gmail_sync_gen`/`gmail_sync_state` — только для `kind = 'gmail'` (для
  остальных NULL).

Учёт существующих ограничений `0001`–`0011` (проверено по файлам миграций):
`0001_init.sql` задаёт `kind IN ('imap','gmail')`, `auth_kind IN
('password','oauth2')`, `CHECK (kind <> 'gmail' OR auth_kind = 'oauth2')` и
`secret_ref TEXT NOT NULL`; `0007_smtp_settings.sql` — `smtp_auth TEXT CHECK
(smtp_auth IS NULL OR smtp_auth = 'password')`. Следствия для `0012`:
`kind = 'gmail'` уже требует `auth_kind = 'oauth2'`, поэтому парольный Gmail
невозможен и без новых `CHECK`; для Microsoft OAuth `smtp_auth` остаётся
`NULL`, расширять его значение `'xoauth2'` не требуется (SMTP-аутентификация
идёт через `AccountAuthenticator` по `auth_kind`); пересборка `accounts` в
`0012` должна сохранить `secret_ref NOT NULL` и перечисленные ограничения
`0001`/`0007`. Миграция `0012` сейчас не создаётся.

`oauth_status` читается как: NULL — OAuth не применяется; `active`;
`reauth_required`. `smtp_auth` для Microsoft OAuth-аккаунта не используется (SMTP
идёт через `AccountAuthenticator` по `auth_kind`), для парольных — как сейчас.

### 15.1. Инвариант и безопасная стратегия Blob GC

**Фактическая схема ссылок на blobs (проверено по коду):** содержимое хранится
content-addressed в `BlobStore` (`blobs/<aa>/<sha256>`), метаданные — в
`blobs(sha256, ...)`; ссылки на blob по `sha256` существуют в четырёх местах:

- `messages.blob_sha256` (`0001_init.sql:74`, `ON DELETE RESTRICT` на
  `blobs.sha256`);
- `attachments.blob_sha256` (`0003_attachment_blob.sql`, `ON DELETE RESTRICT`);
- `outbox.raw_sha256` (`0001_init.sql:148`, `ON DELETE RESTRICT`);
- `draft_attachments.blob_sha256` (`0009_draft_attachments.sql:12`, без FK).

Текущий GC (`services/maintenance.rs`, `adapters/sqlite/blobs.rs`):
`mark_orphans` помечает `blobs.orphan_since` только при `NOT EXISTS` по всем
четырём таблицам; `purge_orphan` в одной транзакции повторно проверяет
`NOT EXISTS` по всем четырём таблицам и окно `ORPHAN_WINDOW_SECS` (24 ч) перед
удалением строки; файлы без строки `blobs` удаляются после того же окна
защиты; временные `.part` — по отдельному часовому окну.

**Инвариант (обязателен для OAuth-этапа и любых изменений синхронизации):**
blob нельзя удалять, пока на него ссылается **хотя бы одна** существующая
строка любого из четырёх источников (`messages`, `attachments`, `outbox`,
`draft_attachments`) с тем же `sha256`. Ссылка — это `sha256`, а не пара
«аккаунт/письмо»: один и тот же content-addressed blob может разделяться
несколькими письмами, вложениями, черновиками и даже аккаунтами (одинаковое
содержимое → одинаковый `sha256`). Подсчёт ссылок не хранится; истина —
наличие любой строки-ссылки в SQLite.

**Сценарии и правила:**

- **Удаление сообщения.** Удаляется только строка сообщения (и его
  `attachments`), физический файл не удаляется в этой же операции. Если на
  `sha256` осталась ссылка (другое письмо, вложение, черновик, outbox) —
  blob не помечается сиротой никогда; если ссылок не осталось — `mark_orphans`
  поставит `orphan_since`, и только через 24 ч `purge_orphan` удалит строку и
  файл после повторной проверки `NOT EXISTS` в той же транзакции.
- **Финальная очистка старого поколения Full Sync.** Удаление строк
  `messages` старого поколения (`gmail_sync_gen <> G` или NULL) не должно
  сопровождаться прямым удалением файлов blob: строки удаляются транзакцией
  финальной сверки, а blob с оставшимися ссылками (новое поколение, вложения,
  черновики, outbox, другой аккаунт) остаются. Осиротевшие после этого blob
  убирает обычный GC по инварианту и окну. Авария между удалением SQL-строки и
  GC безопасна: файл ещё существует, строка `blobs` есть (будет помечена
  сиротой позже) либо файл без строки удалится GC после окна.
- **Удаление аккаунта.** Каскадное удаление строк аккаунта (`messages`,
  `attachments`, `draft_attachments`, `outbox`) удаляет только ссылки. Файлы
  blob не удаляются по аккаунту: если `sha256` ещё используется другим
  аккаунтом/черновиком, blob сохраняется; если ссылок не осталось — обычный GC.
  Поэтому удаление аккаунта не должно вызывать `store.remove` по sha256 из его
  писем.
- **Повторное использование content-addressed blob.** Новое сообщение может
  сослаться на уже существующий `sha256`: привязка (`upsert_in_tx` в
  репозитории сообщений) должна снять `orphan_since`/обновить метаданные в той
  же транзакции, что и вставка ссылки; GC не удаляет такой blob, пока ссылка
  существует. Если blob помечен сиротой, но ещё не истекло окно и на него
  появилась новая ссылка, `purge_orphan` обязан увидеть её через `NOT EXISTS`
  и не удалить строку/файл.
- **Аварийное завершение между удалением SQL-ссылки и физическим удалением
  файла.** Допустимы два порядка и их последствия:
  - ссылка удалена (транзакция закоммичена), файл ещё есть → blob-строка
    помечается сиротой и удаляется GC после окна; потерянных данных нет;
  - строка `blobs` удалена и транзакция закоммичена, файл ещё не удалён →
    файл без строки `blobs` удаляется GC как «неизвестный файл» после окна
    24 ч (если за это время файл не был переиспользован и зарегистрирован —
    `list_sha256` видит строку и не трогает его).
  - Текущая реализация `purge_orphan` (`blobs.rs`) удаляет файл **внутри**
    SQLite-транзакции до коммита (при ошибке — откат). Авария процесса после
    физического удаления файла и до коммита **не гарантирует восстановление
    blob**: строка `blobs` (сирота) остаётся с отсутствующим файлом, и
    восстановить содержимое неоткуда; повторный GC видит `file_existed = false`
    и удаляет строку, но если на этот `sha256` успела появиться новая ссылка,
    файл восстановлен быть не может. В рамках v0.7 схема и код не меняются.

**Блокирующее условие перед включением финальной очистки поколений и
связанного GC (v0.7).** Окно аварии выше — не решённая проблема, а
блокирующее условие реализации, а не только тестовое требование:

- существующая реализация `purge_orphan` не гарантирует восстановление blob
  после аварии между удалением файла и коммитом SQLite-транзакции;
- наличие SQL-ссылки (в `messages`/`attachments`/`outbox`/`draft_attachments`)
  при отсутствующем файле — **недопустимое конечное состояние**; оно не должно
  ни создаваться новым кодом, ни оставаться после восстановления;
- новая ссылка (upsert письма/вложения/черновика, привязка content-addressed
  blob) не должна считаться безопасно созданной, если файла нет и он не может
  быть восстановлен; перед созданием ссылки требуется проверка наличия файла
  (либо чтение/повторная загрузка содержимого у провайдера до ссылки);
- физическое удаление файла должно быть согласовано с SQL-состоянием
  (предпочтительно: сначала коммит удаления SQL-строки/ссылки, затем
  физическое удаление файла; авария между ними оставляет лишний файл, который
  безопасно убирает следующий проход GC, но не строку без файла);
- инвариант shared blobs между аккаунтами и таблицами ссылок сохраняется:
  blob не удаляется, пока на него ссылается хотя бы одна существующая строка
  любого из четырёх источников;
- **до отдельного исправления/проверки этого поведения финальная очистка
  поколений Full Sync и связанный с ней GC не включаются**; тесты сценариев
  ниже (пп. 5, 6, 8, 9) должны быть зелёными на реальном коде GC до включения.

**Обязательные тестовые сценарии Blob GC:**

1. Удаление одного из двух сообщений, разделяющих один `sha256`: blob
   остаётся, ссылка второго письма цела.
2. Финальная сверка Full Sync удаляет старое поколение: blob, на который
   ссылается только старое поколение, становится сиротой и удаляется после
   окна; blob, разделяемый со новым поколением/черновиком/outbox/вложением,
   не удаляется.
3. Удаление аккаунта при общем blob с другим аккаунтом: файл сохраняется;
   после удаления последней ссылки — удаляется GC после окна.
4. Гонка: blob помечен сиротой, затем до истечения окна появляется новая
   ссылка (или новая ссылка вставляется между `mark_orphans` и
   `purge_orphan`) — `purge_orphan` не удаляет строку и файл.
5. Авария/сбой между удалением SQL-ссылки и удалением файла, а также между
   удалением строки `blobs` и удалением файла: после перезапуска GC
   восстанавливает согласованность без потери blob с активными ссылками.
6. Сбой удаления файла внутри `purge_orphan`: транзакция откатывается, строка
   и файл остаются, повторная сверка безопасна.
7. Файл без строки `blobs` (авария записи/удаления): не удаляется раньше окна
   24 ч; файл, зарегистрированный заново, не удаляется как неизвестный.
8. Авария между физическим удалением файла в `purge_orphan` и коммитом SQLite
   (моделируется откатом транзакции после удаления файла): строка без файла
   распознаётся как недопустимое состояние, новая ссылка не создаётся, пока
   файл отсутствует и не восстановим; после исправления GC такое состояние не
   возникает.
9. Попытка привязать новую ссылку на `sha256`, для которого строки есть, а
   файла нет: ссылка отклоняется (или содержимое перезагружается у
   провайдера до вставки ссылки); SQL-ссылка при отсутствующем файле не
   остаётся.

## 16. Отзыв доступа и удаление аккаунта

Понятия разделяются:

- **Удаление локального аккаунта RustMail** — строка SQLite и локальные данные;
  согласие у провайдера не отзывается.
- **Удаление локального refresh token** — запись в Credential Manager; провайдер
  может продолжать считать приложение авторизованным до истечения/ручного отзыва.
- **Завершение локальной сессии** — очистка access token из памяти.
- **Удалённый отзыв разрешений** — запрос к провайдеру. Google: `POST
  https://oauth2.googleapis.com/revoke` с refresh token отзывает выдачу
  (https://developers.google.com/identity/protocols/oauth2/web-server#tokenrevoke,
  **[проверить]** для desktop-клиента). Microsoft: универсального revoke-endpoint
  для публичных клиентов, сравнимого с Google, нет **[проверить]**; надёжно
  завершить выдачу можно только удалением refresh token у себя (и, при
  необходимости, отзывом пользователем в учётной записи Microsoft).
- **Logout в браузере** — завершение сессии Microsoft/Google в браузере; не
  отзывает выданные приложению токены и не является отзывом.

План: при удалении OAuth-аккаунта — локальное удаление (§14) и best-effort
`revoke` у Google (ошибка не блокирует); для Microsoft удалённый revoke на этом
этапе не гарантируется и явно не обещается в UI. UI-текст — «Аккаунт удалён с
этого компьютера», а не «Доступ отозван».

## 17. Безопасность

- Модель угроз: локальный злоумышленник без прав пользователя; сайт в браузере,
  подсовывающий код на loopback; поддельный ответ token-endpoint; утечка токенов
  через логи/БД/IPC.
- Меры: PKCE S256 (перехваченный код бесполезен), одноразовый `state`, listener
  только на loopback-адресах (`127.0.0.1`; для Microsoft — `127.0.0.1` и `::1`
  на одном порту, если выбран redirect на `localhost`, §5.3; не `0.0.0.0`, не
  `::`) с точной проверкой `Host` (§5.2), TLS с проверкой сертификатов
  (`rustls` + `webpki-roots`), `client_secret` Desktop-клиента Google (не
  защищённый секрет, задаётся при сборке) передаётся только в теле token
  request и не попадает в логи/ошибки/БД, refresh token только в
  Credential Manager, access token только в памяти, ID token не используется,
  OAuth HTTP-обмен не следует редиректам на другие хосты.
- Логи/ошибки: никогда не логировать токены, `code`, `verifier`, `state`,
  заголовки `Authorization`, тела ответов token-endpoint; в тексте ошибки —
  только код ошибки провайдера и HTTP-статус. `Debug` обёрток — `<redacted>`.
- HTML-санитизация и обработка пользовательских данных не меняются.

## 18. IPC и UI (фактически реализовано в v0.14; Microsoft и Gmail — проект)

Реализованные команды (`rustmail-app/src/commands/oauth.rs`):

- `get_google_oauth_config() -> { configured: bool }` — статус compile-time
  конфигурации (`google_oauth_configured()`); публичный client ID и secret в UI
  не передаются (v0.19).
- `start_google_login() -> { attemptId: u64 }` — одна активная попытка;
  при отсутствии или некорректности `RUSTMAIL_GOOGLE_CLIENT_ID` /
  `RUSTMAIL_GOOGLE_CLIENT_SECRET` возвращает `oauth_not_configured` до открытия
  браузера, иначе поднимает loopback listener, открывает authorization URL
  Google в системном браузере и ждёт callback в фоновой задаче; повторный
  запуск — `oauth_in_progress`, сбой браузера — `oauth_browser_failed`.
- `cancel_google_login(attemptId) -> bool` — отменяет только попытку с этим
  номером; чужой номер не отменяет активную попытку.
- Событие `google-login-finished`: `{ attemptId, status: "connected" |
  "cancelled" | "error", accountId, email, code, message }`. Токенов,
  authorization code, `state` и authorization URL в IPC-ответах и событии нет.
  Коды ошибок события — коды `OAuthError`: `oauth_denied`, `oauth_cancelled`,
  `oauth_timeout`, `oauth_state_mismatch`, `oauth_callback_invalid`,
  `oauth_exchange_failed`, `oauth_storage_failed`, `oauth_not_configured`,
  `oauth_in_progress`, `oauth_browser_failed`. Сообщение при
  `oauth_exchange_failed` содержит безопасную диагностику v0.17 (HTTP status,
  код ошибки Google, описание, категория) без секретов.

UI (`src/lib/components/AccountManager.svelte`, `src/lib/googleLogin.ts`):
секция «Google-аккаунт» — кнопка «Подключить Google» (полей Client ID/Secret
нет), состояние ожидания входа с кнопкой отмены, сообщения об успехе/отмене/ошибке
и сообщение о недоступности Google-входа, если сборка сделана без credentials;
OAuth-аккаунт в списке отображается как Google-аккаунт без парольных действий. Выбор Microsoft, `oauth_reauth` и
`reauth_required` в UI не реализованы.

## 19. Тестирование (план; фактически реализованные тесты v0.14 — в шапке документа)

Фактически в v0.14 добавлены модульные тесты прикладной границы
`crates/rustmail-app/src/oauth.rs` (Client ID, запуск, отмена, повторный и
параллельный запуск, отказ, ошибка callback/state, ошибка обмена/браузера,
закрытие listener, отсутствие частичного аккаунта/секрета, отсутствие токенов
в событии), allowlist `validate_google_oauth_url` в `commands/link.rs` и
точный набор OIDC scopes в `services/oauth/provider.rs`. Ниже — проектный
план полного набора.

- Протокольная логика по ADR 0003 (`oauth2` 5.0.0; библиотека подключена 20.12.2026):
  PKCE S256 — проверка на векторах RFC 7636 через API библиотеки; собственные
  PKCE/крипто/JWT-парсер не пишутся. Проверяются сборка authorization URL, разбор
  `error`/`error_description`, обмен/refresh через мок HTTP-трейта (без сети).
- Callback: метод/путь/`Host` (точное сравнение `127.0.0.1:{port}`,
  `localhost:{port}`, `[::1]:{port}`; без `starts_with`), дубли параметров,
  лишние параметры, `state` mismatch, одноразовость, отказ провайдера с
  `error_description`; dual-stack listener `127.0.0.1` + `::1` на одном порту
  (для Microsoft `localhost`, §5.3).
- TokenManager: ключ `(account_id, resource)`, single-flight по ресурсу, ротация,
  отсутствие нового refresh token не затирает старый, ошибка сохранения → сбой
  обновления, `invalid_grant` → `reauth_required`, ошибка Graph не ломает Outlook.
  Ротация по варианту A (§12): успешная ротация создаёт новый ключ
  `rustmail-oauth:{id}:v{v+1}` и переключает `oauth_secret_ref` одной
  транзакцией; сбой записи `K_new` → ничего не изменено; сбой SQLite после
  записи `K_new` → активный остаётся `K_old`, `K_new` по `oauth_secret_ref` не
  читается и убирается reconciler; сбой удаления `K_old` → ротация успешна,
  `K_old` — сирота; `invalid_grant` → `reauth_required` без удаления активного
  секрета; чтение идёт только по `oauth_secret_ref`.
- Блокировки TokenManager (§12.1): refresh удерживает `account_op[account_id]`
  на всё время, включая сеть; после ответа провайдера с новым refresh token
  владение `account_op` передаётся отдельной задаче сохранения (неотменяемая
  фаза, §12); `lifecycle_lock` берётся только на критическую секцию после
  ответа, порядок всегда `account_op → lifecycle_lock`; удаление и повторная
  авторизация берут тот же `account_op` → `lifecycle_lock`; reconciler берёт
  только `lifecycle_lock` и не ждёт `account_op`. Сценарий гонки: refresh в
  сети → параллельное удаление ждёт `account_op`; если удаление прошло раньше,
  refresh после сети видит отсутствие строки, не пишет секрет и не возвращает
  access token. `UPDATE ... WHERE id = ? AND oauth_secret_ref = ? AND
  oauth_secret_version = ?` вернул 0 строк → `K_new` удаляется, access token не
  выдаётся, возвращается «аккаунт удалён/изменён». Проверяются: отсутствие
  deadlock (параллельные refresh/удаление/reauth/reconciler), отмена refresh в
  пяти точках (§12, v0.7), `lifecycle_lock` не удерживается во время сети, два
  ресурса Microsoft не создают вложенных блокировок.
- Авария ротации refresh token (§12): провайдер вернул новый refresh token и
  инвалидировал старый, приложение завершилось до записи `K_new` в Credential
  Manager → локально активен `K_old`, следующий refresh может получить
  `invalid_grant` → `reauth_required`; тест не предполагает, что старый токен
  гарантированно работает; также покрываются авария после записи `K_new` до
  SQLite-коммита и после коммита до удаления `K_old`.
- Отмена refresh после получения нового refresh token (§12, v0.7): пять точек —
  (1) до HTTP-запроса; (2) во время HTTP-запроса; (3) после ответа с новым
  refresh token до записи `K_new` — неотменяемая фаза: сохранение выполняет
  отдельная задача с владением `account_op`, отмена UI-запроса не уничтожает
  `K_new`, шаги 2a–2e доводятся до конца; (4) после записи `K_new` до
  SQLite-коммита — при успехе `K_new` активен, при `rows_affected = 0` `K_new`
  удалён, access token не выдан; (5) после коммита до удаления `K_old` — активен
  `K_new`, `K_old` удаляется/reconciler. Полный kill процесса до записи `K_new`
  → сценарий v0.6 (`K_old`, действительность неизвестна, возможен
  `reauth_required`). Проверяется, что `lifecycle_lock` не удерживается в сети и
  порядок `account_op → lifecycle_lock` сохраняется во всех точках.
- Модель Gmail History «журнал дельт меток» (§11.1.1, v0.10) — тесты
  проверяют **отсутствие потери изменений**, а не только успех функций:
  - несколько History records одного письма: `labelsAdded`/`labelsRemoved`
    применяются по возрастанию `historyId`, итог по каждой паре равен
    последнему событию; изменение метки между record (add → remove → add)
    сходится к последнему событию;
  - сообщение существует: `labelsAdded` ставит метку, `labelsRemoved` снимает
    (строки `message_labels`; для `UNREAD`/`STARRED`/`IMPORTANT` — биты
    `flags`);
  - новое письмо (`messagesAdded`): `messages.get` даёт содержимое и базовые
    метки в точке создания; последующие события окна применяются поверх в
    порядке `historyId`; снимок не заменяет метки существующего письма;
  - потенциально устаревший снимок `messages.get` при `messagesAdded`: если
    после создания в окне есть события пар, итог определяется последним
    событием журнала, а не снимком; более новый снимок не приводит к потере
    событий (повторная синхронизация от `C_final` идемпотентно применяет уже
    отражённые события и сходится);
  - конфликт пары `(messageId, labelId)` в `labelsAdded` и `labelsRemoved`
    одного record: пара не применяется и не угадывается по порядку массивов,
    создаётся строка `message_label_uncertainty` с `detected_history_id`;
    состояние пары не меняется; последующее однозначное событие той же пары
    применяется и удаляет пометку; без него пометка остаётся до Full Sync
    baseline, статус показывает недостоверность, а не «синхронизировано»;
    cursor может продвигаться (пометка сохранена, последующие события не
    пропущены); порядок массивов record на результат не влияет;
  - неизвестный локально `labelId`: refresh `labels.list`; если метка не
    найдена — пометка `reason='unknown_label'`, фиктивный mailbox не создаётся;
  - сообщение удалено до получения содержимого: `messagesAdded` + `get` → `404`
    — штатный пропуск; `messagesDeleted` после `messagesAdded` — удаление и
    каскад пометок; `messagesDeleted` и `messagesAdded` в одном record —
    удаление приоритетнее;
  - падение между получением History и применением: SQLite не изменён, cursor
    C0, повтор с C0 не теряет события;
  - падение после применения промежуточной страницы до сохранения cursor:
    cursor C0, повтор с C0 идемпотентен (set/unset, upsert, delete, upsert
    пометок), итоговое состояние сходится;
  - повторно полученная History record: запись с `historyId ≤ C0`
    пропускается; дубль записи с `historyId > C0` идемпотентен; повторный
    `messagesAdded` уже существующего письма не перезаписывает содержимое и
    метки;
  - прерывание пагинации (сеть/`5xx`) и `404` на любой странице: cursor не
    продвигается; `404` → атомарный переход §11.1.3 и Full Sync;
  - cursor при необработанных событиях: сбой `messages.get` для нового письма
    или ошибка применения страницы → финальная транзакция не выполняется,
    cursor остаётся C0/H0; финальная страница + изменения + cursor + снятие
    `gmail_sync_state` — одной транзакцией;
  - восстановление после перезапуска (§11.1.2): сценарии матрицы A–H для
    модели журнала дельт;
  - одновременное изменение сообщения во время синхронизации: новое событие
    попадает в окно (если вошло в ответ) или в следующую синхронизацию от
    `C_final`; снимок `messages.get` его не перезаписывает;
  - события для локально отсутствующего письма (J): `labelsAdded`/
    `labelsRemoved`/`messagesDeleted` игнорируются без ошибки; письмо
    создаётся только `messagesAdded`/Full Sync; события меток того же окна до
    `messagesAdded(m)` дают при создании пометку неопределённости;
  - Full Sync одновременно с новыми изменениями (H): синхронизация
    сериализована; изменения во время загрузки доставляются catch-up от H0;
    базовый снимок и последующий журнал дельт не теряют события;
  - Full Sync baseline снимает старые пометки перебазированных писем;
    финальная сверка удаляет пометки удалённых писем (каскад);
  - существующие IMAP-сценарии синхронизации остаются без изменений
    (регрессионный прогон существующих тестов).
- Контракт результата фоновой задачи сохранения (§12, v0.8): IPC-вызов отменён
  после передачи `account_op` → задача сохранения доводит шаги 2a–2e, при
  успехе access token попадает в кэш `(account_id, resource)`, вызывающий
  ничего не получает; следующий запрос получает токен из кэша (без второго
  refresh) или, при ошибке сохранения, запускает refresh по актуальному
  состоянию SQLite; ошибка фоновой задачи без живого вызывающего фиксируется
  в `RefreshOutcome`, следующий запрос её не «теряет» (повтор/`reauth_required`
  по коду); успех без вызывающего — `K_new` активен, токен в кэше; для
  Microsoft кэш и `RefreshOutcome` разделены по `(account_id, resource)`.
- Gmail Full Sync (§11.1): финальная сверка удаляет только
  `gmail_sync_gen IS NULL/<> G`; письмо, подтверждённое в поколении G, остаётся;
  письма прежнего поколения видимы во время загрузки и до финальной транзакции;
  `messages.get` → `404` в `messages.list` и в `messagesAdded` — штатный
  пропуск/удаление, а не ошибка; `messagesDeleted` имеет приоритет над
  результатом `messages.list`; удаление «после списка, до `get`» и «между
  загрузкой и catch-up» покрыто сценариями таблицы §11.1; повторный Full Sync
  получает новое поколение G+1; `429`/`5xx` не сбрасывают курсор.
- Gmail catch-up и инкрементальная синхронизация (§11.1.1): курсор C0 не
  меняется до финальной транзакции; повтор с C0 после сбоя идемпотентен
  (дублей нет; свойства и метки set/unset); промежуточные коммиты не
  выставляют «синхронизировано»; `history.list` → `404` на любой странице →
  атомарный переход §11.1.3, а не продвижение курсора; финальная страница —
  данные, сверка, курсор из `historyId` ответа без `nextPageToken`, снятие
  `gmail_sync_state` в одной транзакции; при отсутствии финального `historyId`
  состояние не снимается (нет fallback v0.4); `historyTypes` передаётся
  повторяющимся query-параметром (проверить эквивалентность на выбранной
  HTTP-библиотеке); порядок событий одного History record не зависит от порядка
  массивов `messagesAdded`/`messagesDeleted`/`labelsAdded`/`labelsRemoved`
  (включая конфликт label added+removed — пометка `message_label_uncertainty`
  без угадывания результата, правило §11.1.1).
- Атомарный переход §11.1.3: `404` → `profile.get` успешен → одна транзакция
  (`full_download`, новый H0', G+1); ошибка `profile.get` → состояние, H0, G не
  изменены; сбой до/после коммита (G1–G3 §11.1.2); `rows_affected = 0`
  (аккаунт удалён/состояние изменилось) → Full Sync не запускается; после
  перезапуска новая генерация продолжается с первой страницы `messages.list`
  без повторного `profile.get`; прежнее поколение доступно до финальной
  сверки; два параллельных Full Sync одного аккаунта исключены.
- Восстановление (§11.1.2): матрица A–H — сбой до/во время `full_download`,
  между `messages.list` и переходом, во время `history_catchup`, в финальной
  транзакции, после коммита, а также G1–G3 перехода по 404; H0 и поколение G
  при восстановлении существующего Full Sync не меняются (кроме нового
  перехода §11.1.3); новый `profile.get` при восстановлении существующего
  прохода не вызывается.
- `includeSpamTrash`, маппинг меток/флагов, `messages.send` и неопределённый
  результат.
- XOAUTH2 IMAP/SMTP против тестового сервера/мока; отсутствие токенов в логах и
  `Debug`.
- SQLite: миграция `0012` на существующей БД, CHECK-ограничения; проверка, что
  все потребители `secret_ref` различают `auth_kind` (до этого миграция
  блокируется, §14). Создание/удаление/сверка сирот. Reconciler:
  `rustmail-smtp:{id}` живой только при `auth_kind = 'password'` и точном
  `smtp_secret_ref`; `rustmail-oauth:{id}:v{n}` живой только при точном
  `oauth_secret_ref`; неактивные версии и старый формат `rustmail-oauth:{id}` —
  сироты; общая блокировка жизненного цикла не даёт сверке удалить секрет
  между записью и вставкой/переключением SQLite (проверяется параллельным
  запуском создания/ротации и сверки). Сценарий создания: секрет записан,
  строки SQLite ещё нет, параллельный reconciler ждёт `lifecycle_lock` и не
  удаляет секрет. Сценарий удаления: строка SQLite удалена, процесс завершился
  до удаления секрета — после запуска секрет удаляется как сирота, действующие
  секреты других аккаунтов не затрагиваются.
- Blob GC (§15.1): обязательные сценарии 1–9 из §15.1 (общий content-addressed
  blob двух писем/аккаунтов, финальная очистка старого поколения, гонка
  «помечен сиротой → появилась новая ссылка», авария между SQL-удалением и
  удалением файла, сбой удаления файла внутри `purge_orphan`, неизвестный файл
  без строки `blobs`, авария между удалением файла и коммитом SQLite, отказ
  привязки ссылки к отсутствующему файлу). До исправления/проверки окна аварии
  `purge_orphan` финальная очистка поколений и связанный GC не включаются
  (§15.1, §21).
- SQLite/миграция `0012`: матрица `CHECK` (§15) — запрещены оба сочетания
  (`kind = 'gmail'` с `oauth_provider = 'microsoft'` и `oauth_provider =
  'google'` с `kind = 'imap'`); `auth_kind = 'password'` → все `oauth_*` NULL;
  `auth_kind = 'oauth2'` → обязательные поля OAuth NOT NULL, `oauth_tenant_id`
  nullable; Microsoft OAuth → `smtp_secret_ref` NULL.
- Ручная проверка — только с реальными тестовыми OAuth-приложениями.

## 20. Альтернативы

- **Собственная реализация OAuth/PKCE/JWT** — отклонена (§2, ADR 0003); не
  допускается.
- **Библиотека `oauth2` 5.0.0** — принятый вариант (§2, ADR 0003, статус
  «принято»); ещё не подключена из-за недоступности crates.io для `cargo` в
  текущей среде.
- **Встроенный WebView** вместо системного браузера — отклонено: RFC 8252,
  политики Google.
- **Gmail через IMAP/SMTP XOAUTH2** — отклонено в пользу Gmail REST API; SMTP
  Gmail не используется.
- **Один access token Microsoft для Graph и Outlook** — невозможно: разные
  resource servers (§7).
- **Проверка ID token для идентификации Microsoft** — отклонено в пользу Graph
  `/me` (§10).
- **Хранение refresh token в SQLite** — отклонено: требование Credential Manager.
- **Динамический `127.0.0.1` для Microsoft** — не утверждается до проверки (§5.3).
- **Унификация redirect URI Google и Microsoft** — отклонено: разные правила
  провайдеров (§5.3).
- **Запись нового refresh token поверх того же ключа (вариант B ротации)** —
  отклонено в пользу варианта A (§12): при сбое SQLite старый токен уже затёрт,
  reconciler не может согласовать состояние без записи в SQLite.
- **Хранение версии секрета только в имени производного ключа без ссылки в
  SQLite** — отклонено: reconciler не смог бы отличить активную версию от
  сироты; ссылка `oauth_secret_ref` — единственный источник истины.
- **Журнал «секрет записан до вставки» в SQLite для защиты от гонки с
  reconciler** — отклонено в пользу общей блокировки жизненного цикла секретов
  (§14): проще, не требует нового состояния в БД и не оставляет полузаписей.
- **Исходный курсор, «перечитанный» из SQLite на каждой странице, или fallback
  со снятием `gmail_sync_state` без финального курсора** — отклонено (§11.1.1):
  противоречит атомарности «данные + курсор + состояние».
- **Отложенное разрешение конфликтов `labelsAdded`/`labelsRemoved` финальным
  `messages.get` с полной заменой меток (`dirty`-письма, v0.8/v0.9)** —
  отклонено в v0.10 (§11.1.1): корректность требовала недокументированной
  гарантии свежести снимка относительно обработанных History-записей; при
  устаревшем снимке пропущенные события терялись. Заменено моделью «History
  как журнал дельт меток»; `dirty_messages` и финальный `messages.get` не
  используются.
- **Отдельная SQLite-очередь сырых History records до применения (`inbox`)**
  — не выбрано: журнал перечитывается с закоммиченного cursor, а применение
  set/unset/upsert/delete идемпотентно и переживает перезапуск без
  дублирования журнала Gmail и лишних транзакций (§11.1.1, сравнение).
- **Блокировка продвижения cursor при любой неоднозначной паре до
  `messages.get`** — отклонено: неоднозначность сохраняется в
  `message_label_uncertainty`, последующие однозначные события пары
  разрешают её, а вечная блокировка остановила бы синхронизацию всего
  аккаунта без API-гарантии разрешения.
- **Выбранная модель — History как журнал дельт меток (v0.10)** (§11.1.1).

## 21. Открытые вопросы перед реализацией

**Блокирующие:**

1. **Получение зависимости `oauth2` 5.0.0** (§2,
   `docs/adr/0003-oauth2-library-choice.md`): выбор библиотеки решён — ADR 0003
   принят 20.12.2026 (`oauth2` 5.0.0, самописная реализация PKCE и
   OAuth-протокола не допускается). Реализацию блокирует недоступность crates.io
   для `cargo` в текущей среде: нужно получить крейт (рабочий доступ к crates.io
   или согласованный vendor/кэш) и перед подключением проверить по исходникам
   5.0.0 MSRV ≤ 1.85, PKCE S256, произвольные эндпоинты, публичный HTTP-трейт и
   способ отключить `reqwest`.
2. **Redirect URI и loopback listener для Microsoft** (§5.3): правила Entra для
   `http://localhost` (любой порт?) и `http://127.0.0.1`; резолвинг `localhost`
   в `::1`/`127.0.0.1` в Windows и поведение браузеров при listener только на
   `127.0.0.1`; выбор dual-stack `localhost` или `127.0.0.1`/фиксированного
   порта; проверка тестовым приложением Entra и стендом на Windows.
3. **Регистрация тестовых OAuth-приложений** Google (Desktop app) и Microsoft
   (public client, `signInAudience = AzureADandPersonalMicrosoftAccount`,
   redirect URI) — только они дают ручную проверку; в этой среде их нет.
4. **Проверка получения Graph и Outlook access token** (§7): обмен кода на Outlook
   token, получение Graph token через refresh со scope `User.Read`, аудиенция
   `outlook.office.com`, работа одного токена для IMAP и SMTP.
5. **Google OAuth consent screen и Testing** (§4.1/§4.2): подтвердить
   формулировку про 7-дневный refresh token для External/Testing с Gmail scopes,
   лимиты refresh tokens, статус consent screen (Testing / In production) и
   поведение с пользователями вне тестовых. Классификация scopes в §4.1
   зафиксирована в v0.7 (пометки `[проверить]` у классов сняты) и из этого
   блокирующего вопроса исключена; вопросы требований verification/security
   assessment для конкретного приложения — п. 19 (не блокируют проектирование).
6. **Источник Microsoft tenant ID** (§10.3): достоверный источник без
   самодельного разбора JWT (Graph `/organization` с `Organization.Read.All`
   или ID token через проверенную библиотеку) не подтверждён; поле
   `oauth_tenant_id` остаётся nullable и не блокирует аккаунт.
7. **Совместимость заглушки `accounts.secret_ref` для OAuth** (§14,
   «Блокирующее условие»): текущий код читает `secret_ref` как пароль во всех
   местах (`sync.rs`, `idle_watcher.rs`, `drafts.rs`, `mail_send.rs`,
   `accounts.rs`), не проверяя `auth_kind`, а удаление/компенсация удаляют
   секрет по `secret_ref`. До реализации нужно: ветвление всех потребителей по
   `auth_kind`, безопасная заглушка вне семейств `rustmail:*`/
   `rustmail-oauth:*`, пересборка `accounts` в миграции `0012` с CHECK-
   ограничениями и тесты. Без этого v0.5-решение о заглушке не считается
   готовым.
8. **Безопасный Blob GC и окно аварии `purge_orphan`** (§15.1, «Блокирующее
   условие»): текущая реализация `purge_orphan` удаляет физический файл внутри
   SQLite-транзакции до коммита и не гарантирует восстановление blob после
   аварии между удалением файла и коммитом. Наличие SQL-ссылки при отсутствующем
   файле — недопустимое конечное состояние; новая ссылка не должна считаться
   безопасно созданной без существующего/восстановимого файла. **До отдельного
   исправления/проверки этого поведения финальная очистка поколений Full Sync и
   связанный GC не включаются.** Схема БД и код в рамках v0.8 не меняются.
9. **Гарантия свежести снимка `messages.get` — снято в v0.10 (не блокирует).**
   Официальная документация Gmail API (`users.messages.get`,
   `users.history.list`, `guides/sync`, discovery-документ Gmail API v1,
   сверено 20.12.2026) не подтверждает read-after-history consistency
   `messages.get`. Поэтому модель §11.1.1 не использует снимок как
   окончательное состояние меток: метки — проекция упорядоченного журнала
   дельт `labelsAdded`/`labelsRemoved`; `messages.get` даёт содержимое и
   базовый снимок только в точке создания письма (или как базовый снимок
   Full Sync). Остаточное ограничение — базовое предположение Full Sync
   (§11.1.1, правило 4): снимок `messages.get` для уже существовавших писем
   отражает состояние на момент запроса; отдельной гарантии API нет, лечение
   — повторный Full Sync. Неоднозначные пары `(messageId, labelId)` из одного
   record снимком не разрешаются и остаются в `message_label_uncertainty`
   (§11.1.1, правило 6). `Message.historyId` (п. 20) не используется.

**Прочие открытые (не блокируют проектирование):**

10. **Финальный курсор `history.list` — закрыт в v0.6:** подтверждено, что
   `history.list` возвращает `historyId`; при `nextPageToken` есть следующие
   страницы; `historyId` последнего ответа без `nextPageToken` используется как
   новый cursor; устаревший `startHistoryId` может давать `404` и требовать
   Full Sync. Хронологический порядок записей `history.list` (возрастание
   `historyId`) подтверждён документацией 20.12.2026 и моделью §11.1.1
   используется; не документирован и не используется только порядок массивов
   внутри одной record (детерминированный проход и пометка конфликта).
   Открытыми остаются второстепенные оговорки API: формат `historyId`,
   поведение `history.list` без изменений, наличие `historyId` на
   промежуточных страницах (алгоритм его не использует), срок хранения
   истории в конкретном ящике, `history.list` по удалённому/незагруженному
   письму, срок действия `messages.list` `pageToken` между сессиями, а также
   **форма сериализации
   нескольких `historyTypes`** в выбранной HTTP-библиотеке: точная форма не
   подтверждена доступной документацией (повторяющийся query-параметр —
   предположение; форма через запятую не подтверждена) — проверить при
   реализации, не выдавая предположение за факт.
11. Постоянное удаление в Gmail (`https://mail.google.com/`) — нужно ли и когда.
12. Удалённый отзыв разрешений Microsoft (§16) — есть ли применимый endpoint.
13. Замена парольного входа на OAuth для уже добавленного email — отдельный этап.
14. Хосты Outlook SMTP для personal/work-school и аудиенция токена — сверить при
    тестовом подключении.
15. Перечисление записей Credential Manager (`CredEnumerateW`) для сверки сирот.
16. Синтаксис поиска Gmail по `rfc822msgid` для проверки неопределённой отправки.
17. Код ошибки Windows Credential API при удалении уже отсутствующей записи
    (идемпотентность reconciler, §14) — сверить при реализации `CredEnumerateW`.
18. План запроса SQLite для финальной сверки (`DELETE ... WHERE account_id = ?
    AND remote_id IS NOT NULL AND (gmail_sync_gen IS NULL OR gmail_sync_gen <> G)`)
    и необходимость частичного индекса по `gmail_sync_gen` (§11.1, §15) — на
    репрезентативной БД (большое число писем).
19. **Требования Google к конкретному приложению** (§4.1/§4.2): статус OAuth
    consent screen, External/Testing и ограничение refresh token, точный набор
    verification в зависимости от аудитории/scope/распространения, необходимость
    security assessment в выбранном сценарии использования данных — внешние
    вопросы настройки приложения; `gmail.labels` избыточен при `gmail.modify` и
    отдельно не запрашивается. Любому локальному desktop-клиенту автоматически
    security assessment не требуется.
20. **`Message.historyId` как версия состояния письма** (§11.1.1): ресурс
    Message согласно официальной документации (сверено 20.12.2026) содержит
    поле `historyId` с определением «The ID of the last history record that
    modified this message»; не подтверждено, что оно обновляется при каждом
    изменении меток и сравнимо с `historyId`/`id` записей `history.list`.
    Модель v0.10 поле не использует: метки выводятся из журнала дельт, и
    доказывать свежесть снимка через `Message.historyId` не требуется.
    Вопрос остаётся открытым только для возможной будущей оптимизации.

21. **Ручная проверка Google OAuth на живом endpoint**: в v0.18 реальный вход
    был успешно проверен вручную на установленной Windows-сборке (Google-аккаунт
    подключился и появился в переключателе аккаунтов). После перехода на
    compile-time конфигурацию (v0.19, без пользовательского ввода Client ID)
    требуется повторная ручная проверка: вход первым Google-аккаунтом и
    добавление второго без удаления первого на сборке с заданными
    `RUSTMAIL_GOOGLE_CLIENT_ID` и `RUSTMAIL_GOOGLE_CLIENT_SECRET`.

## 22. Источники (официальные; 20.12.2026 дополнительно сверены `users.history`, `users.messages`, discovery-документ Gmail API v1)

Google:
- https://developers.google.com/identity/protocols/oauth2/native-app
- https://developers.google.com/identity/protocols/oauth2
- https://developers.google.com/identity/protocols/oauth2/web-server#tokenrevoke
- https://developers.google.com/workspace/gmail/api/auth/scopes
- https://developers.google.com/workspace/gmail/api/guides/api-specific-auth
- https://developers.google.com/workspace/gmail/api/guides/sync
- https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.messages/list
- https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.messages/get
- https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.history/list
- https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.history
- https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.messages
- https://www.googleapis.com/discovery/v1/apis/gmail/v1/rest (discovery-документ Gmail API v1: схемы `History`, `HistoryLabelAdded`, `HistoryLabelRemoved`, `HistoryMessageAdded`, `HistoryMessageDeleted`, `Message`, `ListHistoryResponse` и описания методов `history.list`/`messages.get`/`messages.list`)
- https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.messages/send
- https://developers.google.com/workspace/gmail/imap/xoauth2-protocol
- https://support.google.com/cloud/answer/10311615 (OAuth consent screen: Testing / тестовые пользователи)
- https://developers.google.com/workspace/gmail/api/reference/rest/v1/users/getProfile
- https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.labels/list
- https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.messages/delete

Microsoft:
- https://learn.microsoft.com/en-us/entra/identity-platform/v2-oauth2-auth-code-flow
- https://learn.microsoft.com/en-us/entra/identity-platform/refresh-tokens
- https://learn.microsoft.com/en-us/entra/identity-platform/id-token-claims-reference
- https://learn.microsoft.com/en-us/entra/identity-platform/reply-url
- https://learn.microsoft.com/en-us/exchange/clients-and-mobile-in-exchange-online/outlook-on-the-web/oauth2-authentication
- https://learn.microsoft.com/en-us/exchange/clients-and-mobile-in-exchange-online/authenticate-imap-pop-smtp
- https://learn.microsoft.com/en-us/graph/api/user-get
- https://learn.microsoft.com/en-us/entra/identity-platform/msal-client-applications
- https://login.microsoftonline.com/common/v2.0/.well-known/openid-configuration (OIDC discovery)
- https://learn.microsoft.com/en-us/graph/api/organization-get
- https://learn.microsoft.com/en-us/graph/api/resources/organization
- https://learn.microsoft.com/en-us/entra/identity-platform/v2-oidc-id-token-claims (claim `tid`; не разбирается нами)

RFC:
- https://www.rfc-editor.org/rfc/rfc8252
- https://www.rfc-editor.org/rfc/rfc7636
