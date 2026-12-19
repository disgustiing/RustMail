# RustMail — Архитектура (Этап 0)

Версия документа: 0.25
Дата: 19.12.2026

Что изменено в 0.25 (исправление этапа 8.3): §14.16 обновлён — регистрация AUMID ярлыком
в меню «Пуск» и инициализация COM перед WinRT-тостом, проверка `ToastNotifier.Setting()`,
диагностические логи границ (без содержимого писем), новые фичи `windows` 0.62.2.

Что изменено в 0.24 (Этап 8.3 — системные уведомления): новый §14.16 — модуль
`services/notifications.rs` в ядре (отбор новых писем, дедупликация, безопасное событие),
`SyncService::sync_account_notifying` для фоновой синхронизации и IDLE, нативный WinRT-тост
Windows в `rustmail-app/src/notifications.rs`, настройка `notify_new_mail`.
Не проверено компиляцией/тестами в этой сессии (команды были заблокированы).

Что изменено в 0.23 (Этап 8.2 — IMAP IDLE): новый §14.15 — протокол IDLE в
собственном `adapters/imap/proto.rs`, порт `ImapIdle`, адаптер `ImapClient::idle_cycle`,
`IdleWatcher` (один INBOX на аккаунт, координация через `SyncCoordinator`, backoff,
fallback на периодическую синхронизацию), интеграция в `StorageState` и `RunEvent::Exit`.

Что изменено в 0.22 (Этап 8.1 — фоновая синхронизация): новый §14.14 — менеджер
`BackgroundSyncManager`, `SyncCoordinator`, интеграция в Tauri setup/`RunEvent::Exit`,
событие `account-synced` для frontend; `tokio` в ядре включает feature `macros`.

Что изменено в 0.21 (Этап 6.7.1): новая политика редиректов One-Click в `adapters/https.rs`
(дочитывание заголовков 3xx, разбор `Location`, один шаг 307/308 только на тот же HTTPS-хост
и порт с повторной SSRF/TLS-проверкой; поля `RedirectInfo` вместо URL) и настройки
приватности — §14.13. В §14.12 строка «без редиректов» заменена актуальным правилом.

Что изменено в 0.20 (исправления Этапа 6.7): `NewsletterView.sender_email` — `Option<String>`
с чистым адресом (нормализация `normalized_sender_email` через существующий
`parse_address_public` + `validate_email`); `sender_blocked` и фильтр писем по отправителю
сопоставляют чистый email с `from_addr` вида `Имя <адрес>`. Политика One-Click не менялась.
Раздел «Заблокированные отправители» в AccountManager показывается всегда.
Статус: согласовано; реализованы Этапы 0–5, стабилизационный этап после Этапа 5, исправления 0.14 и 0.15, Этапы 6.1–6.2 (интерфейс создания письма, WYSIWYG-редактор), Этап 6.3 (SMTP-отправка), Этап 6.4 (система черновиков), Этап 6.5 (вложения при отправке), Этап 6.6 (ответы и пересылка) и Этап 6.7 (рассылки, безопасная отписка, блокировка отправителей).

Что изменено в 0.19 (Этап 6.7): фактические контракты рассылок, отписки и локальной блокировки
описаны в новом §14.12 (миграция `0011_newsletters.sql`, `adapters/newsletter.rs`,
`adapters/https.rs`, `services/unsubscribe.rs`, IPC и панель заблокированных в
`AccountManager.svelte`).

Что изменено в 0.18 (Этап 6.5, вложения): фактические контракты вложений черновиков описаны в
новом §14.10 (миграция `0009_draft_attachments.sql`, `DraftAttachmentService`, лимиты,
жизненный цикл блоба, MIME `multipart/mixed`); §10.5 дополнен третьим видом активных ссылок на
блоб (`draft_attachments.blob_sha256`); §14.8–14.9 — убраны устаревшие оговорки «вложения не
прикрепляются / не хранятся». §14.6 остаётся проектным замыслом; реализация вложений отличается
и описана в §14.10.

Что изменено в 0.17 (Этап 6.4, черновики): фактические контракты системы черновиков описаны в
новом §14.9; §14.6 остаётся проектным замыслом (JSON-payload, вложения черновика в `drafts/`,
флаг аккаунта «синхронизировать черновики») — реализация отличается: черновик хранится в
колонках таблицы `drafts` (миграция `0008_drafts.sql`), вложения в черновиках не поддерживаются,
серверная копия создаётся автоматически при наличии папки Drafts. Автосохранение — debounce
2 с после последнего изменения (не фиксированные 3 с после ввода, а после последнего
изменения), плюс сохранение при закрытии редактора. Остальные разделы не менялись.

Что изменено в 0.14 (Этап 6.3, SMTP-отправка): фактические контракты отправки описаны в
новом §14.8. §14.1–14.7 остаются проектным замыслом исходящей очереди (worker, `outbox`,
`probe_state`, `confirmed_by`): она НЕ реализована — отправка синхронная, из открытого
редактора, без очереди и таблицы `outbox`, автоматической повторной отправки нет вовсе,
неопределённый итог (`DeliveryOutcome::Indeterminate`) возвращается пользователю с
предупреждением, а не ставится в состояние `uncertain`. Остальные разделы (§6–§13, §15–§20)
не менялись.

Что изменено в 0.13 (исправления 0.15, ручной запуск Windows 10 / Mail.ru; Этап 6 не начинался):
- §12, HTML и картинки: `sanitize_html` (`adapters/mime.rs`) добавляет схемы `data`/`cid` в
  `ammonia`, но `attribute_filter` оставляет их только в `img src` (`data:image/*` без SVG,
  инертный маркер `BLOCKED_IMAGE_PREFIX`, `cid:`); `data:`/`cid:` в `a href` и прочих
  атрибутах отбрасываются. `substitute_loaded_images` заменяет значение `src` с маркером
  целиком (раньше подстановка не срабатывала). После загрузки документ повторно проходит
  `sanitize_html` и `frame_document` (CSP `img-src data:`), `data:`-URI сохраняются.
  `SANITIZER_VERSION = 2`: старые письма переразбираются из EML-блоба при открытии.
- §12, вложения: встроенными считаются только части с `part.is_inline()` и Content-ID;
  обычные вложения (в т.ч. картинки с Content-Disposition: attachment и Content-ID) не
  фильтруются из списка, CID-картинки остаются только в теле. Запасное имя — «Вложение N».
- §12, массовые операции и список: лимит списка 200 не ограничивает выбор — IPC
  `count_messages` отдаёт реальное число писем папки, режим «вся папка» передаётся флагом и
  выполняется на сервере (`mark_mailbox_seen` по всем письмам с UID, `move_mailbox_messages`
  по всем письмам папки), id и UID дедуплицируются; UI показывает «выбрано N загруженных» /
  «выбрано N писем в папке» / «выбрать все N писем в папке» и отдельную от синхронизации
  статистику списка; результаты массовых действий подписаны по операции.

Что изменено в 0.12 (исправления по итогам ручного запуска Этапа 5, части 1–6):
- §7.2: `UID FETCH` ограничен `MAX_MESSAGE_BYTES = 32 МиБ` на письмо; слишком большой литерал
  вычитывается и отбрасывается порциями, остальные письма пачки сохраняются, UID попадает в
  `FetchOutcome.failures`; `SyncService` не сохраняет такие UID, не двигает `last_uid` за
  минимальный неудачный UID и повторяет его на следующем синке без дублей. Массовые действия —
  `mark_messages_seen` (порции по 100 UID, `UID STORE +FLAGS (\Seen)`, локальный флаг только
  после подтверждения сервера), `mark_mailbox_seen`, `move_messages` (только роли `archive`/
  `trash`, `UID MOVE`, метка исходной папки снимается только после успеха). Отдельной очереди
  исходящих операций и `UIDPLUS`-отката нет: при ошибке сервера запись остаётся как была и
  действие можно повторить.
- §12 п. 1, 4: внешние `http(s)` `img src` при санитизации заменяются на инертный маркер
  `data:application/x-rustmail-blocked,<hex URL>`; `cid:` и `data:` сохраняются. Загрузка
  внешних картинок — только по кнопке «Загрузить изображения» (`load_remote_images`), HTTP/1.1
  реализован вручную на `rustls`/`webpki-roots` без `reqwest` (его нет в offline-кэше): только
  `http`/`https` без учётных данных, только публичные адреса (IP-литералы, `localhost`/`.local`/
  `.internal` и все адреса из DNS проверяются до подключения), до 3 редиректов с повторной
  проверкой, ≤ 5 МБ на картинку, ≤ 20 картинок на письмо, таймаут 10 с, только `image/*` без
  SVG; байты подставляются в документ как `data:`-URI и документ повторно проходит `ammonia`
  и `frame_document`. Встроенные `cid:`-картинки подставляются из BlobStore и после загрузки
  внешних. Ограничение частоты 1 запрос/сек на хост не реализовано.
- §12 п. 1 (имена вложений): запасные имена «Вложение N» / «Изображение N» (N с 1) вместо
  имени файла от сервера, если оно пустое или небезопасное.
- Интерфейс: строки UI вынесены в `src/lib/i18n.ts` (русский по умолчанию); оригинальные имена
  папок, темы и адреса не переводятся.

Что изменено в 0.11 (стабилизация после Этапа 5): курсор IMAP разделён на
`mailboxes.last_uid` (наибольший UID, успешно обработанный для текущего UIDVALIDITY) и
`mailboxes.uid_next` (значение UIDNEXT из SELECT, не являющееся курсором FETCH); миграция
`0004_mailbox_cursor.sql`, CHECK ослаблен иначе: `uid_validity` обязателен только при
заданном `last_uid`/`uid_next`. Остальные контракты §6–§12 не менялись.

Что изменено в 0.10 (Этап 5): миграция `0003_attachment_blob.sql` добавляет
`attachments.blob_sha256 TEXT REFERENCES blobs(sha256)` и индекс — связь вложения с
content-addressed блобом, которой не было в §9 (иначе вложения нельзя дедуплицировать и
учитывать в GC). Остальные решения §6–§12 не менялись: IMAP FETCH расширяет существующий
адаптер, MIME-разбор — `mail-parser`/`ammonia`/`html2text`, хранение — существующие SQLite и
BlobStore.

Что изменено в 0.9 (Этап 4): уточнение схемы — роль папки `\All` (RFC 6154) добавлена в CHECK
`mailboxes.role` миграцией `0002_mailbox_role_all.sql` (`'all'`). Контракты портов `ImapProbe` и
`SecretStore`, сервис аккаунтов и IPC-команды Этапа 4 соответствуют §7–§8 без изменений.

Что изменено в 0.8 (Этап 3): миграция `0001_init.sql` (`rustmail-core/src/adapters/sqlite/
migrations/`) доведена от эскиза до рабочей схемы — 13 таблиц по §9, включая `message_search`
(внешняя content-таблица FTS5) и `messages_fts` (`unicode61 remove_diacritics 2`,
`prefix '2 4'`) с триггерами AI/AU/AD; `accounts`/`mailboxes`/`messages` созданы со всеми
уникальными и проверочными ограничениями. Реализованы репозитории (`adapters/sqlite/`:
`accounts.rs`, `mailboxes.rs`, `messages.rs`, `blobs.rs`, `search.rs`) — параметризованные
запросы, транзакции для связанных изменений, ошибки через `CoreError`; FTS5-поиск с
безопасным построением MATCH-запроса (`build_fts_query` — quoted-термины, операторы ввода
нейтрализуются) и ранжированием `bm25(messages_fts)`. `BlobStore` (`adapters/files/
blobstore.rs`) уточняет §10: единое хранилище профиля `blobs/<aa>/<sha256>`, потоковая запись
с одновременным подсчётом SHA-256 во временный `.part` + `sync_all` + атомарный rename,
существующий корректный блоб не перезаписывается, чтение всегда проверяет хэш. GC
(`services/maintenance.rs`) реализует §10.5: окно защиты 24 ч для сирот и бесхозных файлов,
`.part` — отдельное окно 1 ч, удаление файла и строки в одной транзакции, запуск в фоне при
старте, повтор безопасен. `CoreError` дополнен вариантами `Migration`, `Storage`,
`InvalidSha256`, `BlobCorrupted`, `Integrity`; наружу через IPC уходят только обобщённые
коды (`storage_error`, `invalid_input`). Решения §9–11 не менялись — уточнения: путь блобов
— только общий на профиль (вариант «на аккаунт» не используется); `messages.blob_sha256` —
FK на `blobs.sha256` с `ON DELETE RESTRICT`; письмо и его строка `message_search`
создаются/обновляются/удаляются в одной транзакции.

Что изменено в 0.7 (подэтап 2.2.3): `src/lib/components/MessageViewer.svelte` стал просмотрщиком
письма основного интерфейса: тело запрашивается IPC-командой `message_body` по выбранному id,
HTML-версия показывается только через `MessageFrame` (второго iframe нет, фронтенд HTML не
собирает), есть переключатель HTML/текст, разбор состояний `not_found`/ошибка и список имён
вложений. Санитизация по-прежнему Этап 5; демо-HTML доверенный. Решения не менялись.

Что изменено в 0.6 (подэтап 2.2.2-D): iframe и перехват навигации вынесены в единственный
компонент `src/lib/components/MessageFrame.svelte` (sandbox `allow-same-origin`, `srcdoc`
с документом от `frame_document`, attach/detach слушателей, backstop, `open_link`, императивный
API `inspect`/`readWindowFlag`/`checkHandlers`/`recreate`/`reset`, отчёты `FrameReport`);
`LinkSpike.svelte` остался диагностическим экраном — критерии, журнал, кнопки и интерпретация
отчётов, собственной iframe-логики больше не содержит. Второй реализации iframe в проекте нет.
Решения не менялись.

Что изменено в 0.5 (подэтап 2.2.1): сборка HTML-документа для `iframe` вынесена в единственное
место — `crates/rustmail-app/src/commands/html.rs` (`FRAME_CSP` + `frame_document`), CSP-константа
перенесена туда без изменения политики, фикстура спайка переведена на неё же; добавлена команда
`message_body(id)` и контракт `MessageBodyView` (см. §12 п. 2). Решения не менялись.

Что изменено в 0.4 (§12 п. 3, спайк 2.1): зафиксировано временное отклонение — вместо
`tauri-plugin-opener` и `tauri-plugin-dialog` используются `windows-sys` 0.61.2
(`MessageBoxW`/`ShellExecuteW`), причина и условия пересмотра описаны в §12 п. 3; в таблице
зависимостей статус обоих плагинов помечен как «пока не подключён». Решения не менялись.

Что изменено в 0.3 (по итогам вашего согласования Outbox/`uncertain`): `outbox` хранит собранный
MIME целиком (`raw_sha256`) и результат проверки (`probe_state`, `probe_at`), попытки получили
`trigger` и снимок `Message-ID`; подтверждение отправки различает сервер, найденную копию и
решение человека (`confirmed_by`); `not_found` больше не переводит письмо в `failed`, повтор идёт
с исходным `Message-ID` и исходными байтами; GC учитывает ссылки из `outbox`, записи `uncertain`
не удаляются автоматически; добавлен §14.7 — состояния отправки в интерфейсе.

Что изменено в 0.2 (по итогам вашей проверки): курсор синхронизации разнесён по областям
(Gmail — аккаунт, IMAP — папка) — §7, §9; отправка получила состояние «результат неизвестен»
со сценарием восстановления — §14; blob-хранилище стало единым для профиля, с учётом ссылок,
сборкой мусора и защитой от аварийной записи — §10; OAuth переведён на крейт `oauth2`,
уточнены минимальные scopes — §13; добавлена модель угроз локального хранения и путь
к шифрованию без перестройки — §13.4; механизм перехвата ссылок заменён (custom scheme
в iframe на Windows не работает) и помечен как требующий спайка — §12, п. 3.

Документ описывает проект целиком, но реализуется он поэтапно: в Этапе 1 появляется
только каркас, остальное подключается по мере прохождения этапов из `RustMail_TZ.md`.

---

## 1. Ключевые решения и их альтернативы

| # | Решение | Альтернативы | Почему так |
|---|---------|--------------|------------|
| Р1 | Два крейта: `rustmail-core` (без Tauri) + `rustmail-app` (Tauri-оболочка) | Один крейт; воркспейс из 6+ крейтов по слоям | Граница слоёв становится проверяемой компилятором: `core` не может позвать webview, а тестируется без запуска окна. Воркспейс по слоям на этом объёме даёт только накладные расходы (кросс-крейтовые рефакторинги, медленная сборка). |
| Р2 | Фронтенд: Svelte 5 + Vite (SPA), без SvelteKit | SvelteKit со static adapter; React + Vite; Solid | SPA-режим Tauri не нужен SSR и файловая маршрутизация: 6 экранов дешевле развести собственным стором маршрута, чем тянуть адаптер и prerender-конфиг. Меньше конфигурации — меньше поломок при упаковке. |
| Р3 | Чтение Gmail — Gmail REST API, чтение IMAP — IMAP; **отправка у всех провайдеров — SMTP** (Gmail SMTP с XOAUTH2) | Gmail и читать, и отправлять через API; всё через IMAP | Двух путей на одну операцию быть не должно (риск дублей и расхождений). Но отправка — единственное место, где дублирование даёт выигрыш: SMTP-путь один на всех, меньше кода, одинаковые draft/outbox-правила, а письмо в Gmail всё равно попадает в «Отправленные» автоматически. |
| Р4 | IMAP-клиент — `async-imap` 0.12 с `runtime-tokio` | `imap` 2.4 (блокирующий, релиз от 02.2025); `imap-codec`+`imap-next` (sans-IO); свой клиент | `imap` год без релиза и блокирующий: в Tokio его пришлось бы заворачивать в `spawn_blocking` с мьютексом на соединение — это те же проблемы, что и у async-клиента, плюс лишний поток на аккаунт. `async-imap` поддерживается (релизы 0.11.3 → 0.12.0 за последние 5 месяцев), имеет `Session::idle()`. Sans-IO `imap-next` + `imap-codec` — более надёжный протокольный слой, но без TLS, таймаутов и IDLE: это писать самому (месяц работы). Держим `async-imap` за собственным тонким фасадом, чтобы замена оставалась локальной. |
| Р5 | Одно соединение на аккаунт = одна задача-актор; IDLE — **отдельное** соединение | IDLE на основном соединении с разрывом по `DONE`; одно соединение на папку | Сервер разрешает 5–15 соединений, второго хватает. IDLE монополизирует сессию, а `async-imap` сдаёт `Handle`, который занимает `&mut Session`; совмещать его с очередью команд через `select!` — источник гонок и зависаний. Отдельный watcher проще отлаживать и безопасно перезапускать. |
| Р6 | HTML писем санитизируется в Rust (`ammonia`), хранится в БД уже безопасным, показывается в изолированном `<iframe sandbox>` с жёстким CSP; внешние картинки запрещены до явного разрешения | Санитизация в JS (DOMPurify); без iframe; рендер в основном документе | Двойная защита: `ammonia` снимает XSS ещё до webview, iframe+CSP не даёт письму тянуть трекеры и ломать вёрстку приложения. В Tauri XSS дешевле эксплуатировать, чем в браузере (рядом IPC), поэтому санитизация не должна зависеть только от JS. |
| Р7 | Вложения и исходные письма — файлы на диске (content-addressed), в SQLite только метаданные | BLOB в SQLite | BLOB от 100 КБ раздувают страницы/WAL, замедляют вакуум и ломают инкрементальный бэкап; файл естественно открывается системным приложением и не требует команды Tauri на каждый байт. |
| Р8 | Полнотекстовый поиск — FTS5 (в bundled-сборке SQLite доступен по умолчанию), индексируется извлечённый текст, не HTML | `LIKE '%…%'`; отдельный поисковый движок | FTS5 даёт ранжирование `bm25()`, префиксный поиск и сниппеты при нулевой инфраструктуре. `LIKE` по 100 тыс. писем — секунды на запрос. Внешний движок (Tantivy) — на этом объёме лишняя зависимость и второй индекс. |
| Р9 | OAuth 2.0 (PKCE, loopback-redirect) — на крейте `oauth2` 5.0.0; своим кодом остаются только loopback-слушатель, проверка `state` и хранение токена | Свой PKCE-модуль (~150 строк); `yup-oauth2` | Криптография и парсинг token-endpoint — не место для самодельного кода. 5.0.0 (21.01.2025) — стабильный мажор, репозиторий живой: коммиты от 21–22.02.2026, готовится 6.0; PKCE S256, refresh и revoke покрыты тестами автора. В крейте принципиально нет того, что нужно desktop-приложению: `TcpListener` на `127.0.0.1:0`, открытие системного браузера, Credential Manager. Эти ~80 строк и есть наша часть, она проверяется тестом против локального фейкового OP. |
| Р12 | Одно content-addressed хранилище на профиль: `%APPDATA%/RustMail/blobs/<aa>/<sha256>`, учёт ссылок — в таблице `blobs` | Каталог `blobs` внутри аккаунта; BLOB в SQLite | Дедупликация между аккаунтами возможна только в общем пространстве имён: прежняя схема `accounts/<id>/blobs` дедупликацию внутри аккаунта давала, между аккаунтами — нет, то есть противоречила сама себе. Учёт в БД, а не «имя файла = хэш» держит открытой дверь к шифрованию на диске (§13.4). |
| Р13 | Переход по ссылке перехватывается в родительском документе: `iframe sandbox="allow-same-origin"` без `allow-scripts`, родитель ставит `click`-обработчик на `contentDocument` и вызывает IPC | `rustmail-link://` с обработкой навигации в Rust; `postMessage` из письма | На Windows `wry` подписывается только на `NavigationStarting` (документ верхнего уровня), `FrameNavigationStarting` не регистрирует, а WebView2 не поддерживает произвольные схемы нативно — `wry` эмулирует их переписыванием в `http(s)://` и перехватом `WebResourceRequested`. Переход внутри iframe до Rust поэтому не доедет (§12, п. 3). |
| Р14 | Курсор синхронизации разнесён по области: `accounts.gmail_history_id` (аккаунт) и `mailboxes.uid_validity/uid_next/modseq` (папка) | Один JSON-курсор в `mailboxes.sync_cursor` | `historyId` у Gmail относится ко всему ящику, а не к метке: копия в каждой метке — это N независимых курсоров на один поток событий, отсюда и повторная обработка, и потерянные изменения. Типизированные колонки дают индексы, CHECK-и и отсутствие JSON-миграций. |
| Р15 | Модель меток нормализована: письмо может лежать в нескольких «папках» (`message_labels`) | Одно поле `mailbox_id` | У Gmail метки many-to-one, у IMAP — ровно одна папка. Одна таблица снимает расхождение моделей, не заставляя код помнить, какой провайдер перед ним; для IMAP в таблице всегда одна строка. |
| Р16 | Порядок в очереди задач: аккаунт-актор + токен-семафор на аккаунт, глобальный лимит соединений | Пул соединений; задача на папку | IMAP-соединение не потокобезопасно и не должно использоваться параллельно; актор сериализует доступ и делает таймауты предсказуемыми. |

---

## 2. Стек и версии

Версии проверены по crates.io и npm 14.12.2026. В `Cargo.toml`/`package.json` фиксируются
точные версии (не `^`), обновление — осознанной задачей.

**Rust (backend)**

| Крейт | Версия | Назначение |
|-------|--------|------------|
| `tauri` | 2.13.1 | окно, IPC, упаковка (requires Rust ≥ 1.95) |
| `tokio` | 1.54.2 | рантайм (`rt-multi-thread`, `macros`, `time`, `sync`) |
| `sqlx` (sqlite) | 0.9.1 | БД, миграции, `runtime-tokio` (MSRV 1.94) |
| `serde` / `serde_json` | 1.0.230 | сериализация домена и IPC |
| `thiserror` | 2.0.21 | ошибки |
| `tracing` / `tracing-subscriber` / `tracing-appender` | 0.1.44 / 0.3.23 / 0.2.5 | структурные логи, ротация файлов |
| `reqwest` | 0.13.5 | Gmail REST, аватарки, прокси-загрузка картинок |
| `async-imap` | 0.12.0 | IMAP + IDLE, `runtime-tokio` |
| `lettre` | 0.11.26 | SMTP, MIME-сборка, XOAUTH2 |
| `mail-parser` | 1.0.5 | разбор MIME (MSRV 1.98) |
| `ammonia` | 4.2.6 | санитизация HTML |
| `html2text` | 0.17.4 | текстовая версия для индекса и сниппетов |
| `keyring` | 4.2.0 | Windows Credential Manager |
| `oauth2` | 5.0.0 | PKCE, token-endpoint, refresh, revoke (features `reqwest`, `rustls-tls` — без `native-tls`) |
| `uuid` | 1.29.3 | идентификаторы (v7) |
| `chrono` | 0.4.46 | время |
| `sha2` / `hex` | 0.11.3 / 0.4.3 | хэши blob'ов, `Message-ID`, ключи дедупликации |
| `base64` / `url` / `rand` | 0.23.1 / 2.5.9 / 0.10.5 | MIME, CID, loopback-`state` |
| `bitflags` | 2.13.2 | флаги писем |
| `async-trait` | 0.1.92 | async-порты |
| `rustls` | 0.23.49 | TLS для IMAP/SMTP/REST |
| `futures` | 0.3.34 | стримы/`select!`-хелперы |
| `tauri-plugin-opener` | 2.7.3 | открытие ссылок и файлов — **предусмотрен архитектурой, пока не подключён** (§12 п. 3) |
| `tauri-plugin-dialog` | 2.9.0 | диалоги сохранения/открытия — **предусмотрен архитектурой, пока не подключён** (§12 п. 3) |
| `tauri-plugin-notification` | 2.8.1 | toast-уведомления Windows |
| `tauri-plugin-single-instance` | 2.5.5 | один экземпляр приложения |

**Frontend**

| Пакет | Версия |
|-------|--------|
| `svelte` | 5.61.0 |
| `vite` | 8.4.2 |
| `@sveltejs/vite-plugin-svelte` | 7.3.3 |
| `typescript` | 7.0.2 |
| `svelte-check` | 4.8.0 |
| `@tauri-apps/api` / `-cli` | 2.13.0 / 2.13.1 |

Локально: `rustc 1.100.1`, `cargo 1.100.1`, `node 26.13.0` — все MSRV покрыты.
TypeScript 7 — свежий мажор; если `svelte-check` 4.8 даст расхождения, на Этапе 1
откатываемся на предыдущую мажорную версию и фиксируем это в отчёте этапа.

Не подключаем: SvelteKit, snowpack-подобные сборщики, UI-киты, ORM (SeaORM/Diesel),
CSS-фреймворки, i18n-библиотеки, менеджеры состояний. Всё это не окупается на объёме
приложения из 6 экранов.

---

## 3. Слои и границы

```
┌──────────────────────────── rustmail-app (Tauri) ─────────────────────────────┐
│  Presentation: команды IPC (thin), состояние приложения, события в webview     │
│        │                                                                       │
│        ▼                                                                       │
│  Application: сценарии (add_account, sync_now, send, search, mark_read)        │
└────────┬──────────────────────────────────────────────────────────────────────┘
         │  вызовы use-case                                     ▲ события
         ▼                                                      │
┌──────────────────────────── rustmail-core ────────────────────┴────────────────┐
│  Domain: типы (Account, Mailbox, Message, Attachment, Address), инварианты,     │
│          чистые функции (threading, нормализация темы, построение MIME)        │
│  Application services: SyncEngine, OutboxWorker, OAuth, SearchService          │
│  Ports (traits): MailBackend, RealtimeSource, SecretStore, Clock                │
│  Adapters: imap/, gmail/, sqlite/ (репозитории), files/ (blob-хранилище)       │
└────────────────────────────────────────────────────────────────────────────────┘
```

Правила зависимостей (проверяются ревью и модульной структурой):

1. `domain` не знает ни о `tokio`, ни о `sqlx`, ни о `reqwest` — только `serde`, `chrono`, `uuid`.
2. `application` зависит от `domain` и от портов (traits), но не от конкретных адаптеров.
3. Адаптеры реализуют порты; связывание — в composition root (`rustmail-app/src/setup.rs`).
4. Единственный способ попасть на диск или в сеть — через репозиторий/адаптер, внедрённый как `Arc<dyn …>`.

Четыре слоя из ТЗ сохраняются, но `Domain` — это модуль, а не отдельный крейт: на 8–10 тыс.
строк это правильный размер гранулярности.

---

## 4. Структура каталогов

```
RustMail/
├── Cargo.toml                  # [workspace] members = core, app
├── rust-toolchain.toml         # channel = "stable" (фиксация после Этапа 1)
├── crates/
│   ├── rustmail-core/
│   │   ├── Cargo.toml
│   │   └── src/
│   │       ├── lib.rs
│   │       ├── domain/
│   │       │   ├── mod.rs
│   │       │   ├── account.rs        # Account, AuthKind, ProviderKind, Security
│   │       │   ├── mailbox.rs        # Mailbox, MailboxRole
│   │       │   ├── message.rs        # Message, Flags, RemoteId
│   │       │   ├── attachment.rs
│   │       │   ├── outbound.rs       # OutgoingMessage, Draft
│   │       │   └── threading.rs      # расчёт thread_key
│   │       ├── ports/
│   │       │   ├── mod.rs
│   │       │   ├── mail_backend.rs   # MailBackend, SyncScope, SyncCursor, ChangeSet
│   │       │   ├── realtime.rs       # RealtimeSource
│   │       │   ├── secrets.rs        # SecretStore
│   │       │   ├── blob_store.rs     # BlobStore (единственная точка записи файлов)
│   │       │   └── repos.rs          # AccountRepo, MessageRepo, BlobRepo, ...
│   │       ├── adapters/
│   │       │   ├── imap/
│   │       │   │   ├── mod.rs
│   │       │   │   ├── connection.rs # актор соединения, таймауты
│   │       │   │   ├── fetch.rs      # BODYSTRUCTURE/ENVELOPE/FETCH
│   │       │   │   ├── idle.rs       # watcher на отдельном соединении
│   │       │   │   └── map.rs        # IMAP <-> домен
│   │       │   ├── gmail/
│   │       │   │   ├── mod.rs
│   │       │   │   ├── client.rs     # REST, retry, пагинация
│   │       │   │   ├── history.rs    # historyId уровня аккаунта, раскладка событий по меткам, 404 -> полный ресинк
│   │       │   │   └── map.rs        # labels/parts <-> домен
│   │       │   ├── sqlite/
│   │       │   │   ├── mod.rs
│   │       │   │   ├── migrations/   # 0001_init.sql, ...
│   │       │   │   ├── accounts.rs
│   │       │   │   ├── messages.rs
│   │       │   │   └── search.rs     # FTS5: запросы, индексация
│   │       │   ├── files/
│   │       │   │   └── blobstore.rs  # запись/чтение блобов: tmp+fsync+rename, проверка размера
│   │       │   └── keyring_store.rs
│   │       ├── services/
│   │       │   ├── sync.rs           # SyncEngine
│   │       │   ├── outbox.rs         # отправка, фазы SMTP, состояние uncertain
│   │       │   ├── oauth.rs          # loopback-слушатель + oauth2-крейт, scopes
│   │       │   ├── sanitize.rs       # ammonia-политика + версия правил
│   │       │   ├── mime.rs           # разбор и сборка
│   │       │   ├── maintenance.rs    # GC блобов, подметание tmp/, восстановление после сбоя
│   │       │   └── search.rs
│   │       └── error.rs
│   └── rustmail-app/
│       ├── Cargo.toml
│       ├── build.rs
│       ├── tauri.conf.json
│       ├── capabilities/default.json
│       ├── icons/
│       └── src/
│           ├── main.rs
│           ├── setup.rs          # composition root, миграции, восстановление сессий
│           ├── commands/         # IPC-поверхность
│           └── events.rs         # broadcast -> emit
├── src/                          # фронтенд (Vite root)
│   ├── main.ts
│   ├── App.svelte
│   ├── lib/
│   │   ├── api.ts                # типизированные обёртки invoke
│   │   ├── types.ts              # зеркало доменных DTO (генерируется вручную)
│   │   ├── stores/               # account, mailbox, message-list, sync-status
│   │   └── components/
│   │       ├── MailListView.svelte
│   │       ├── MessageViewer.svelte      # просмотр письма: MessageFrame + метаданные
│   │       ├── Composer.svelte
│   │       └── Settings/
│   └── app.css
├── index.html
├── package.json
├── vite.config.ts
├── tsconfig.json
├── docs/
│   ├── architecture.md           # этот документ
│   └── adr/                      # решения по мере необходимости
└── RustMail_TZ.md
```

---

## 5. Доменная модель

```rust
// domain/message.rs (эскиз)
pub struct MessageId(pub i64);                     // локальный rowid

pub enum RemoteId {                                // чем письмо опознаётся у сервера
    Imap { uid: u32, uid_validity: u32 },
    Gmail { id: String },                          // стабильный base64url id
}

pub struct Message {
    pub id: MessageId,
    pub account_id: AccountId,
    pub remote: RemoteId,
    pub thread_key: String,      // см. threading.rs
    pub subject: String,
    pub from: Vec<Address>,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub sent_at: DateTime<Utc>,
    pub size: u32,
    pub flags: Flags,            // bitflags: SEEN | FLAGGED | ANSWERED | DRAFT | DELETED
    pub labels: Vec<MailboxId>,  // 1 элемент для IMAP, N для Gmail
    pub has_attachments: bool,
    pub has_remote_content: bool,
    pub snippet: String,
    pub blob: Option<BlobRef>,   // ссылка на .eml в blob-хранилище
}
```

```rust
// domain/sync.rs — курсор живёт в той области, к которой относится (§7.1)
pub enum SyncScope {
    Account,                        // Gmail: historyId покрывает весь ящик
    Mailbox(MailboxId),             // IMAP: UIDVALIDITY/UIDNEXT/MODSEQ — на папку
}

pub enum SyncCursor {
    Gmail { history_id: String },   // непрозрачная строка: сравнивать и складывать нельзя
    Imap { uid_validity: u32, uid_next: u32, modseq: Option<u64> },
}

pub struct ChangeSet {
    pub scope: SyncScope,
    pub next_cursor: SyncCursor,    // сохраняется в той же транзакции, что и changes
    pub changes: Vec<MessageChange>,
    pub more: bool,                 // у Gmail — есть nextPageToken
}

pub struct MessageChange {
    pub remote: RemoteId,
    pub kind: ChangeKind,           // Added | LabelsChanged | FlagsChanged | Removed
    pub labels_added: Vec<MailboxId>,   // Gmail: дельта из history.list; IMAP: пусто
    pub labels_removed: Vec<MailboxId>,
    pub refetch_meta: bool,         // локально нет строки или дельта неполна -> messages.get
}

// domain/blob.rs
pub struct BlobRef { pub sha256: String, pub size: u64 }  // путь вычисляется, в БД не хранится

// domain/outbox.rs
pub enum DeliveryState { Queued, Sending, Uncertain, Sent, Failed, Canceled }
pub enum SmtpPhase { Connecting, Greeting, Auth, MailFrom, RcptTo, DataPrompt, BodySent, ReplyReceived }

// Чем подтверждена отправка. Три разных факта, и UI обязан их различать (§14.7):
// 'Smtp' — сервер ответил 250 после точки; 'ServerCopy' — найдена копия на сервере;
// 'User' — человек нажал «Подтвердить отправку». Ни один из них не равен «письмо доставлено».
pub enum ConfirmedBy { Smtp, ServerCopy, User }

// Результат проверки «есть ли копия на сервере» (§14.3). Проверка состояние не меняет,
// кроме случая Found; NotFound — никогда не доказательство неотправки.
pub enum ProbeOutcome { Found, NotFound, Unavailable }

// Кто инициировал попытку доставки: воркер (auto) или человек (user_retry).
pub enum AttemptTrigger { Auto, UserRetry }
```

- Инвариант `ChangeSet`: `next_cursor` записывается **только** в транзакции, которая применила
  `changes`. Курсор, сдвинутый без данных, — это потерянные письма; данные без курсора — безопасны
  (повторная обработка идемпотентна).
- `thread_key` — `References[0]`, иначе `In-Reply-To`, иначе нормализованная тема
  (срезаны `Re:`, `Fwd:`, `AW:`, `FW:`, любые `[ ]`-префиксы, приведена к нижнему регистру,
  схлопнуты пробелы). Для Gmail берётся `threadId` — он надёжнее.
- Флаги — битовая маска, а не набор строк: одна колонка, дешёвые индексы по непрочитанным.
- Вложения в `Message` — только метаданные (имя, тип, размер, `part_path`).

---

## 6. Архитектура адаптеров провайдеров

### 6.1 Порты

```rust
#[async_trait]
pub trait MailBackend: Send + Sync {
    /// Полный список «папок»/меток с их состоянием.
    async fn list_mailboxes(&self) -> Result<Vec<RemoteMailbox>>;

    /// Изменения с момента курсора. Область задаёт вызывающий и берёт её из адаптера:
    /// у Gmail это весь аккаунт, у IMAP — конкретная папка.
    /// Реализация сама решает, спросить UID-диапазон или history.list.
    async fn changes(&self, scope: &SyncScope, cursor: &SyncCursor, limit: usize)
        -> Result<ChangeSet>;

    /// Тело письма: сырой RFC822 (или уже разобранный payload), метаданные, вложения.
    async fn fetch_message(&self, id: &RemoteId) -> Result<RawMessage>;

    /// Метаданные без тела — для сообщений, о которых мы узнали только id
    /// (Gmail history отдаёт события и по письмам, которых локально нет).
    async fn fetch_meta(&self, ids: &[RemoteId]) -> Result<Vec<MessageMeta>>;

    /// Локальные изменения, уходящие на сервер.
    async fn apply(&self, op: RemoteOp) -> Result<()>;   // set_flags, move, delete, append
}

#[async_trait]
pub trait RealtimeSource: Send {
    /// Стрим сигналов «в папке что-то произошло». Ошибки реконнекта — внутри.
    fn subscribe(&self, scope: SyncScope) -> BoxStream<'static, RealtimeEvent>;
}
```

Ключевое решение: **порт описывает не протокол, а задачи синхронизации**. `changes(scope, …)` —
это «дай мне то, что изменилось в этой области», а не «сделай FETCH 10:20». Поэтому Gmail-адаптер
и IMAP-адаптер сводятся к одному контракту без протечек протокола в общий код. Область — часть
контракта, а не деталь реализации: у Gmail `historyId` относится к ящику целиком (§7.2), и порт,
который умеет спрашивать только «изменения в папке», заставил бы либо дублировать курсор на каждую
метку, либо протаскивать Gmail-специфику в движок.

Второе решение: **`RealtimeSource` вынесен из `MailBackend`**. Транспорт факта «пришло письмо»
у провайдеров принципиально разный (IDLE / опрос `historyId`), а остальное совпадает.
Каррирование push-механизма в `MailBackend` заставило бы IMAP-адаптер знать о Gmail-тактике.

### 6.2 Какие данные где живут

| Понятие | IMAP | Gmail API | Как сводится в домене |
|---------|------|-----------|------------------------|
| Папка | имя mailbox + delimiter | `labelId` (INBOX, SENT, TRASH, SPAM, пользовательские) | `Mailbox { remote_key, role }` |
| Роль папки | эвристика по имени + `\Sent`, `\Trash`, `\Junk`, `\Drafts` special-use | фиксированные системные метки | `MailboxRole::{Inbox, Sent, Drafts, Trash, Spam, Archive, Custom}` |
| Идентификатор письма | `UID` + `UIDVALIDITY` | `message.id` (стабилен) | `RemoteId` |
| Область и курсор | папка: `UIDNEXT` + `UIDVALIDITY` (новые), CONDSTORE `MODSEQ` (флаги) | **аккаунт**: `historyId` + `users.history.list` | `SyncScope::Mailbox` / `SyncScope::Account` |
| Изменения | UID-диапазон, `CHANGEDSINCE` | `messagesAdded / messagesDeleted / labelsAdded / labelsRemoved` | `ChangeSet` (дельта меток, а не «новая папка») |
| Флаги | `\Seen \Flagged \Answered \Draft \Deleted` | метки `UNREAD`, `STARRED`, `SENT`, `DRAFT`, `TRASH`, `SPAM` | `Flags` bitflags |
| Удаление | `\Deleted` + `EXPUNGE` или MOVE | метка `TRASH` (+ удаление) | `RemoteOp::Move{to: Trash}` / `Delete` |
| Push | IDLE | `users.watch` требует Pub/Sub (сервер!) | `RealtimeSource` |
| Вложения | `BODYSTRUCTURE`, затем `FETCH BODY[]<off.len>` | `payload.parts` или `format=raw` | `RawMessage` → разбор `mail-parser` |

### 6.3 Почему Gmail не ходит через IMAP

Если у Gmail-аккаунта работают и API, и IMAP, неизбежны два источника истины: `UID` из IMAP
и `id` из API описывают одно письмо по-разному. Любое переключение путей даёт дубли или
потерянные флаги. Поэтому: **`AccountKind::Gmail` никогда не создаёт IMAP-соединение**.
IMAP-код не содержит ветвлений вида «если gmail», Gmail-код не знает про UID.
Исключение — отправка: она идёт SMTP-путём (см. §12) и провайдера не различает.

### 6.4 Общее между адаптерами (где не дублировать)

Оба адаптера возвращают `RawMessage { rfc822: Bytes, envelope: Option<Envelope> }` и делегируют
дальнейшую работу общему коду: `mime::parse()` (`mail-parser`) → домен + текст для индекса;
`sanitize::render()` → безопасный HTML; `threading::key()` → поток; blobstore → `.eml` на диск.
Именно эта общая часть — 70% кода приёма, и она пишется один раз.

---

## 7. Синхронизация

### 7.1 Схема

```
            ┌────────── SyncEngine (общий, не знает протоколов) ──────────┐
            │  цикл по аккаунтам:  reconcile() → fetch() → store() → emit() │
            └───────┬──────────────────────────────┬───────────────────────┘
                    │ MailBackend.changes()        │ RealtimeSource
          ┌─────────▼─────────┐          ┌─────────▼─────────┐
          │ ImapBackend       │          │ IdleWatcher       │
          │ (UID/UIDVALIDITY) │          │ (async-imap idle) │
          └───────────────────┘          └───────────────────┘
          ┌───────────────────┐          ┌───────────────────┐
          │ GmailBackend      │          │ HistoryPollSource │
          │ (history.list)    │          │ (таймер 60–300 с) │
          └───────────────────┘          └───────────────────┘
```

`SyncEngine` не интерпретирует курсор, но знает его **область**: `SyncScope::Account` у Gmail,
`SyncScope::Mailbox` у IMAP. Хранение следует за областью:

| Область | Где лежит курсор | Что означает |
|---------|------------------|--------------|
| Аккаунт (Gmail) | `accounts.gmail_history_id`, `accounts.gmail_history_synced_at` | `historyId`, с которого запрашивается `history.list`; один на ящик |
| Папка (IMAP) | `mailboxes.uid_validity`, `uid_next`, `modseq`, `flags_synced_modseq` | докуда дочитана папка и докуда сверены флаги |

Типизированные колонки вместо JSON: CHECK-и, индексы, запрос «какие папки отстали» без разбора
JSON, и никаких миграций формата при смене адаптера.

Три инварианта, на которых держится отсутствие потерь и дублей:

1. **Курсор двигается только вместе с данными.** `next_cursor` пишется в той же транзакции, что
   и `changes`. Сбой посреди страницы → откат → та же страница перечитывается.
2. **Повторная обработка безопасна.** Применение `ChangeSet` идемпотентно: upsert по
   `(account_id, remote_id)`, метки — операции над множеством, FTS — по rowid с заменой.
   Поэтому «данные без курсора» — не ошибка, а повтор; ошибка только «курсор без данных».
3. **Курсор не сравнивается и не арифметизируется.** `historyId` — непрозрачная строка;
   `uid_next`/`modseq` монотонны только в пределах одной `UIDVALIDITY`.

### 7.2 IMAP

- Первичная синхронизация папки: `EXAMINE` → `UIDVALIDITY`, `UIDNEXT`, `EXISTS`, (если есть)
  `HIGHESTMODSEQ` → `FETCH 1:* (UID FLAGS INTERNALDATE RFC822.SIZE ENVELOPE BODYSTRUCTURE)`
  порциями по 200–500 UID (сначала последние 500, остальное фоном, чтобы интерфейс был готов
  за секунды).
- Инкремент: если `UIDVALIDITY` изменился — полный ресинк папки (старые строки папки удаляются,
  `last_uid` сбрасывается). Иначе `UID FETCH <last_uid+1>:* (…)`, после успешной обработки
  `last_uid = max(UID обработанных)`; `uid_next` сохраняет значение UIDNEXT от сервера
  (может быть NULL, если сервер его не прислал) и курсором FETCH не используется.
- Флаги: при наличии CONDSTORE — `FETCH ... (FLAGS) (CHANGEDSINCE modseq)`; `modseq` из ответа
  пишется вместе с флагами. Без него — периодический `FETCH 1:* (FLAGS)` по активным папкам
  (Inbox — раз в 5 мин, остальные — при открытии).
- Удаления: без QRESYNC сервер не сообщает «удалён UID 17»; удаление детектируется сверкой
  множества UID в пределах окна (например, последние 1000) раз в N циклов. Это документированное
  ограничение, а не баг: потеря возможна только для писем, удалённых на сервере, пока клиент был
  закрыт, и только за пределами окна.
- Курсор папки — несколько чисел, а не строка. `last_uid` — последний обработанный UID и он
  не сдвигается вперёд «на всякий случай»: пропущенный диапазон потом не восстановить.
  `UIDNEXT` — следующий UID, который назначит сервер; это не курсор.
- Тела писем не тянутся в фоне целиком: сначала конверт+структура (это дёшево), тело —
  при открытии письма или для индексации текста (см. §11 о выборе).

### 7.3 Gmail

Ключевое отличие от IMAP: **`historyId` относится ко всему ящику, а не к метке.** Отсюда решение
и все следствия:

- Курсор один — `accounts.gmail_history_id`. Синхронизация идёт в области `SyncScope::Account`:
  N меток не должны опрашивать `history.list` N раз (иначе N курсоров на один поток событий —
  это ровно та ошибка, которую мы исправляем).
- Первичный синк — по меткам (`users.messages.list(labelIds=…)`, `fields=id,threadId`), но
  результат сливается в одно локальное состояние с метками в `message_labels`.
- Инкремент: `users.getProfile` даёт актуальный `historyId`; `users.history.list(startHistoryId)`
  возвращает записи `messagesAdded`, `messagesDeleted`, `labelsAdded`, `labelsRemoved`
  и `messages[]` с текущим набором `labelIds`.
- **Раскладка событий по меткам** — на нашей стороне, через `message_labels`:
  - `messagesAdded` (письмо появилось в ящике) — upsert строки, метки из `message.labelIds`;
  - `labelsAdded` / `labelsRemoved` — **дельта по конкретному письму**, применяется как операции
    над множеством строк `message_labels`: `+INBOX`, `-INBOX`, `+Метка`. Письмо, у которого
    снят `INBOX`, остаётся в архиве и продолжает находиться поиском — оно не «переезжает» и
    не исчезает;
  - `messagesDeleted` — окончательное удаление (не корзина): строка и её метки удаляются,
    блоб уходит в сборку мусора (§10.5);
  - пустая дельта (`labelsRemoved` без `labelsAdded`) — нормальный случай, а не удаление письма.
- Письмо, которого локально нет (событие по старому письму, получившему новую метку),
  дочитывается `fetch_meta`: иначе появится метка без письма, и список покажет пустую строку.
- Идемпотентность и защита от повторов: дельта меток — множество, upsert по `(account_id,
  remote_id)`. Дополнительно после применения страницы письма, у которых изменились метки,
  сверяются с `get(format=metadata)` только если у нас нет строки или список меток пуст
  (страховка от события по неизвестному письму), а не «на всякий случай» — иначе квоты уходят
  на перепроверку самих себя.
- Протухший курсор: `history.list` отвечает **404**, если `startHistoryId` недействителен
  (по документации метода `historyId` валиден «как минимум неделю, иногда считанные часы»).
  → `SyncCursorExpired` → полный ресинк, затем `getProfile` даёт новый `historyId`, и только
  после успешного полного ресинка он записывается в `accounts`.
- Пагинация: `history.list(maxResults=500, pageToken)`. Одна страница — одна транзакция
  «изменения + `historyId` из ответа». Так после падения на середине не нужно угадывать,
  где остановились; повторная обработка уже применённых записей безопасна (инвариант §7.1).
- `accounts.gmail_history_synced_at` — время последнего успешного цикла. Курсор старше 6 суток →
  превентивный полный ресинк, не дожидаясь 404 (курсор может протухнуть, пока приложение
  закрыто, и тогда каждое первое включение после отпуска стоило бы полного ресинка «с нуля
  по 404» вместо планового).
- Push: `users.watch` требует Pub/Sub с публичным endpoint, а своего сервера у нас нет.
  `RealtimeSource` — опрос `history.list` (60 с при активном окне, 300 с в фоне, интервал
  настраивается). Это ограничение архитектуры desktop-приложения, а не недоделка.
- Квоты: `messages.get` — 5 units, `messages.list`/`history.list` — 5 и 2; лимит 250 units/сек
  на пользователя → потолок ~50 `get`/сек. Пакетный `batch`-эндпоинт Gmail закрыл в 2023,
  поэтому метаданные первичного синка — это N отдельных `get(format=metadata)`; 5 000 писем
  ≈ 100 с на пределе квоты, что приемлемо для первого запуска и недопустимо для каждого.

### 7.4 Общий конвейер записи

1. `ChangeSet` → нормализация области (для Gmail `scope=Account`, затронутые метки собираются
   из применённых дельт) → дедупликация по `RemoteId` (UNIQUE-индекс) → upsert.
2. Новое письмо: `fetch_message` сырого MIME → `BlobStore::put()` (идемпотентно по `sha256`,
   атомарная запись — §10.3) → `mail-parser` → домен + текст → INSERT в `messages`,
   `message_labels`, `message_search` (→ FTS5).
3. Транзакция: 50–200 писем **и** `next_cursor` на коммит; WAL не любит тысячи мелких коммитов,
   но и не прощает курсор, записанный отдельно от данных.
4. После коммита — событие `mail:changed { account_id, mailbox_ids[], added, updated }` в webview,
   чтобы список обновился инкрементально (фронт сам решает, перезапросить страницу или вставить).

---

## 8. Асинхронный IMAP и Tokio

### 8.1 Модель

Одно соединение = одна задача-актор. Никаких `Arc<Mutex<Session>>` и `spawn_blocking`.

```
SyncEngine ──mpsc<Command>──► ImapConnectionActor ──► TcpStream+TLS ──► сервер
                                   │  один владелец Session
                                   └─► mpsc<Result> / oneshot в ответ
```

- `Command`: `ListMailboxes`, `FetchEnvelopes{range}`, `FetchBody{uid}`, `SetFlags{…}`,
  `Move`, `Append`, `Reconnect`, `Shutdown`.
- Актор держит `Session`, выполняет команды по одной, на каждый вызов — `tokio::time::timeout`
  (по умолчанию 30 с на команду, 90 с на большие FETCH).
- Очередь `mpsc` с ограничением (256): перегрузка видна как `try_send`-ошибка, а не как
  неограниченный рост памяти.
- Разрыв соединения → актор отвечает `Error::Disconnected` на все висящие команды, ждёт
  `backoff` (1s, 2s, 4s … до 5 мин, с джиттером) и переподключается, затем повторяет
  идемпотентные команды.

### 8.2 IDLE

- Отдельное соединение на аккаунт, только для `INBOX` (при необходимости — для других папок
  опционально; по умолчанию одна).
- `Session::idle()` возвращает `Handle`; ждём с таймаутом `29 мин` — сервер обязан ответить
  `* OK Still here` максимум через 29 мин, и сам разорвёт связь позже; перевыставляем IDLE
  каждые 25 мин, чтобы не ловить гонку на границе.
- Пока IDLE активен, остальные команды идут через основной актор — конфликта нет.
- Выход из IDLE: по таймауту, по `Shutdown`, при засыпании системы (событие окна) —
  затем пересоздаём соединение: после сна TCP-сессия часто уже мертва.
- Событие `RealtimeEvent::NewMail` → `SyncEngine` будит папку с приоритетом, не дожидаясь
  интервала опроса.

### 8.3 Риски async-imap и защита

- Крейт небольшой (151 звёзд, 32 открытых issue) и не гарантирует идеального соответствия
  RFC. Митигация: фасад `ImapConnectionActor` — единственное место, где типы `async-imap`
  видны; замена на sans-IO `imap-next` + `imap-codec` (или на `tokio-rustls` + свой парсер)
  не затронет `SyncEngine`.
- TLS: `rustls` (без OpenSSL в дереве зависимостей) + `webpki-roots` для IMAP/Gmail REST;
  Stripe-подобных экзотических CA у почтовых серверов не встречается, но если встретится —
  фолбэк на системные корни Windows (`rustls-native-certs`) включается флагом.
- Пароли/токены не хранятся в `Session` дольше, чем нужно: после `LOGIN`/`AUTHENTICATE`
  переменная с секретом обнуляется, `Debug` для `Credentials` — вручную, без вывода.
- Gmail/Outlook требуют `AUTHENTICATE XOAUTH2` — реализуется отдельной командой в фасаде.

---

## 9. База данных

Один файл SQLite на профиль приложения: `%APPDATA%/RustMail/rustmail.db`.
Параметры соединения: `journal_mode=WAL`, `synchronous=NORMAL`, `foreign_keys=ON`,
`busy_timeout=5000`, `temp_store=MEMORY`. Пул `SqlitePoolOptions` (4–8 соединений);
запись идёт батчами из одного места (SyncEngine/Outbox), чтение — из IPC-команд параллельно.

Миграции: `sqlx::migrate!("./migrations")`, встроенные в бинарь, применяются при старте
до открытия UI; каждая миграция — отдельный файл, вперёд-совместимый (без `DROP` пользовательских данных).

```sql
-- 0001_init.sql (эскиз, финализируется на Этапе 3)
PRAGMA foreign_keys = ON;

CREATE TABLE accounts (
    id            TEXT PRIMARY KEY,                      -- uuid v7
    email         TEXT NOT NULL UNIQUE,
    display_name  TEXT,
    kind          TEXT NOT NULL CHECK (kind IN ('imap','gmail')),
    auth_kind     TEXT NOT NULL CHECK (auth_kind IN ('password','oauth2')),
    username      TEXT NOT NULL,
    secret_ref    TEXT NOT NULL,                         -- ключ записи в Credential Manager
    imap_host TEXT, imap_port INTEGER, imap_security TEXT CHECK (imap_security IN ('tls','starttls')),
    smtp_host TEXT, smtp_port INTEGER, smtp_security TEXT CHECK (smtp_security IN ('tls','starttls')),
    -- Курсор Gmail: ОДИН на аккаунт — historyId описывает весь ящик, а не метку (§7.3)
    gmail_history_id        TEXT,
    gmail_history_synced_at INTEGER,                     -- последний успешный инкремент
    gmail_full_sync_at      INTEGER,                     -- последний полный ресинк
    -- Достоверна ли проверка отправки: NULL = неизвестно, 0/1 = определено автотестом (§14.3)
    server_saves_sent       INTEGER CHECK (server_saves_sent IN (0,1)),
    sync_interval_s  INTEGER NOT NULL DEFAULT 300,
    is_enabled    INTEGER NOT NULL DEFAULT 1,
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL,
    CHECK (kind <> 'gmail' OR auth_kind = 'oauth2')
);

CREATE TABLE mailboxes (
    id           INTEGER PRIMARY KEY,
    account_id   TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    remote_key   TEXT NOT NULL,                          -- имя папки либо labelId
    name         TEXT NOT NULL,                          -- отображаемое имя
    role         TEXT NOT NULL CHECK (role IN ('inbox','sent','drafts','trash','spam','archive','all','custom')),
    delimiter    TEXT,
    -- Курсор IMAP: на папку (§7.2). У Gmail-меток эти колонки остаются NULL.
    uid_validity INTEGER,
    uid_next     INTEGER,                                -- UIDNEXT сервера, не курсор FETCH
    last_uid     INTEGER,                                -- последний успешно обработанный UID
    modseq       INTEGER,                                -- HIGHESTMODSEQ, если сервер его отдал
    flags_synced_modseq INTEGER,                         -- докуда сверены флаги (CONDSTORE)
    last_sync_at INTEGER,
    total_count  INTEGER NOT NULL DEFAULT 0,
    unread_count INTEGER NOT NULL DEFAULT 0,
    UNIQUE (account_id, remote_key),
    CHECK ((uid_next IS NULL AND last_uid IS NULL) OR uid_validity IS NOT NULL),
    CHECK (uid_next IS NULL OR uid_next > 0),
    CHECK (last_uid IS NULL OR last_uid >= 0)
);

-- Учёт content-addressed хранилища (§10). Файл адресуется по (sha256), путь вычисляется.
-- Таблица — единственный «адресный справочник»: имя файла не обязано быть хэшем,
-- поэтому шифрование на диске добавляется без изменения схемы (§13.4).
CREATE TABLE blobs (
    sha256     TEXT PRIMARY KEY,                         -- hex, 64 символа
    size       INTEGER NOT NULL,                         -- байт в файле; проверяется при чтении
    created_at INTEGER NOT NULL,
    verified_at INTEGER,                                 -- последняя успешная проверка размера/хэша
    state      TEXT NOT NULL DEFAULT 'ok' CHECK (state IN ('ok','damaged')),
    orphan_since INTEGER                                 -- NULL = есть ссылки; иначе время сиротства
);

CREATE TABLE messages (
    id              INTEGER PRIMARY KEY,
    account_id      TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    remote_uid      INTEGER,                             -- IMAP
    remote_id       TEXT,                                -- Gmail message.id
    uid_validity    INTEGER,
    rfc_message_id  TEXT,
    thread_key      TEXT NOT NULL,
    subject         TEXT NOT NULL DEFAULT '',
    from_addr       TEXT NOT NULL,                       -- JSON-массив адресов
    to_addr         TEXT NOT NULL,
    cc_addr         TEXT NOT NULL DEFAULT '[]',
    sent_at         INTEGER NOT NULL,
    size            INTEGER NOT NULL DEFAULT 0,
    flags           INTEGER NOT NULL DEFAULT 0,          -- bitflags
    has_attachments INTEGER NOT NULL DEFAULT 0,
    has_remote_content INTEGER NOT NULL DEFAULT 0,
    snippet         TEXT NOT NULL DEFAULT '',
    blob_sha256     TEXT REFERENCES blobs(sha256) ON DELETE RESTRICT,  -- письмо целиком (§10)
    sanitizer_version INTEGER NOT NULL DEFAULT 0,
    created_at      INTEGER NOT NULL,
    CHECK (remote_uid IS NOT NULL OR remote_id IS NOT NULL)
);
CREATE UNIQUE INDEX ux_messages_imap   ON messages(account_id, uid_validity, remote_uid) WHERE remote_uid IS NOT NULL;
CREATE UNIQUE INDEX ux_messages_gmail  ON messages(account_id, remote_id)             WHERE remote_id IS NOT NULL;
CREATE INDEX ix_messages_list ON messages(account_id, sent_at DESC);
CREATE INDEX ix_messages_thread ON messages(account_id, thread_key);
CREATE INDEX ix_messages_blob ON messages(blob_sha256);  -- для подсчёта ссылок и GC (§10.5)

-- Принадлежность письма «папкам»: 1 строка для IMAP, N для Gmail
CREATE TABLE message_labels (
    message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    mailbox_id INTEGER NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    PRIMARY KEY (message_id, mailbox_id)
);
CREATE INDEX ix_labels_mailbox ON message_labels(mailbox_id);

CREATE TABLE message_bodies (
    message_id  INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
    html_safe   TEXT,                                    -- результат ammonia
    text_plain  TEXT                                     -- html2text, для сниппетов и поиска
);

CREATE TABLE attachments (
    id         INTEGER PRIMARY KEY,
    message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    part_path  TEXT NOT NULL,                            -- "1.2" — путь в BODYSTRUCTURE/payload
    filename   TEXT NOT NULL DEFAULT '',
    mime       TEXT NOT NULL DEFAULT 'application/octet-stream',
    size       INTEGER NOT NULL DEFAULT 0,
    content_id TEXT,                                     -- для inline/cid
    is_inline  INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX ix_attachments_message ON attachments(message_id);

-- Только текст для поиска; внешняя «контентная» таблица FTS5
CREATE TABLE message_search (
    rowid       INTEGER PRIMARY KEY,
    subject     TEXT NOT NULL DEFAULT '',
    sender      TEXT NOT NULL DEFAULT '',
    recipients  TEXT NOT NULL DEFAULT '',
    body        TEXT NOT NULL DEFAULT ''
);

CREATE VIRTUAL TABLE messages_fts USING fts5(
    subject, sender, recipients, body,
    content = 'message_search', content_rowid = 'rowid',
    tokenize = 'unicode61 remove_diacritics 2',
    prefix = '2 4'
);

CREATE TABLE outbox (
    id         INTEGER PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    -- JSON OutgoingMessage: получатели, тема, plain, HTML, список вложений (§14.1).
    -- Источник истины для «что именно отправляли»; MIME собирается из него один раз.
    payload    TEXT NOT NULL,
    -- Собранный MIME целиком, записанный в blob-хранилище ДО первой попытки (§14.1).
    -- Повтор из uncertain отправляет ровно эти байты, а не пересобранное письмо.
    -- Вложения лежат внутри MIME; отдельной таблицы ссылок не нужно (§10.1).
    raw_sha256 TEXT REFERENCES blobs(sha256) ON DELETE RESTRICT,
    send_at    INTEGER NOT NULL,
    attempts   INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    -- uncertain — SMTP-сервер мог принять письмо, подтверждение не получено (§14.3)
    state      TEXT NOT NULL CHECK (state IN ('queued','sending','uncertain','sent','failed','canceled')),
    -- Детерминированный Message-ID, известен ДО отправки и не меняется при повторе
    message_id_header TEXT NOT NULL,
    -- Копия в «Отправленные»: 0 — не сделана, 1 — сделана, 2 — не нужна (сервер копирует сам)
    sent_copy  INTEGER NOT NULL DEFAULT 0 CHECK (sent_copy IN (0,1,2)),
    uncertain_since INTEGER,                             -- когда получен неопределённый результат
    -- Результат последней проверки «есть ли копия на сервере». Состояние не меняет,
    -- кроме found → sent (§14.3). not_found никогда не переводит письмо в failed.
    probe_state TEXT NOT NULL DEFAULT 'never'
                CHECK (probe_state IN ('never','found','not_found','unavailable')),
    probe_at    INTEGER,
    -- Чем подтверждена отправка: 'smtp' | 'server_copy' | 'user' (§14.7). NULL у неотправленных.
    confirmed_by TEXT CHECK (confirmed_by IN ('smtp','server_copy','user')),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX ix_outbox_due ON outbox(state, send_at);

-- Каждая попытка доставки. Нужна ровно для одного: после аварийного завершения понять,
-- на какой фазе SMTP умер последний процесс (§14.4). Записи не удаляются и не перезаписываются.
CREATE TABLE outbox_attempts (
    id          INTEGER PRIMARY KEY,
    outbox_id   INTEGER NOT NULL REFERENCES outbox(id) ON DELETE CASCADE,
    started_at  INTEGER NOT NULL,
    finished_at INTEGER,
    -- Кто начал попытку: воркер или нажатие «Повторить отправку» (§14.3)
    trigger     TEXT NOT NULL DEFAULT 'auto' CHECK (trigger IN ('auto','user_retry')),
    -- Снимок Message-ID именно этой попытки: значение то же, что в outbox, но история
    -- не зависит от возможной будущей правки outbox.message_id_header
    message_id_header TEXT NOT NULL,
    -- Последняя достоверно достигнутая фаза протокола (см. SmtpPhase, §5)
    phase       TEXT NOT NULL CHECK (phase IN ('connecting','greeting','auth','mail_from',
                                               'rcpt_to','data_prompt','body_sent','reply_received')),
    result      TEXT CHECK (result IN ('accepted','rejected','transient','connection_lost','uncertain')),
    smtp_code   INTEGER,                                 -- например 250, 421, 550
    error       TEXT,                                    -- без тел письма и без учётных данных
    pid         INTEGER                                  -- чтобы отличить «наш» процесс от чужого
);
CREATE INDEX ix_outbox_attempts ON outbox_attempts(outbox_id, id DESC);

CREATE TABLE drafts (
    id         INTEGER PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    payload    TEXT NOT NULL,                            -- JSON OutgoingMessage
    updated_at INTEGER NOT NULL
);

CREATE TABLE settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
```

Счётчики `total_count`/`unread_count` денормализованы в `mailboxes`: без них список папок
требует `COUNT(*)` по `message_labels` на каждое открытие окна.

Почему курсоры не JSON (изменение к §0.1): `sync_cursor TEXT` смешивал две разные области —
аккаунт и папку. У Gmail одна запись `mailboxes` на метку, и курсор `historyId` размножался по
меткам: опрос каждой метки сдвигал свой курсор, события между метками терялись, а повторно
обработанные письма приходили N раз. Теперь `historyId` живёт только в `accounts`, а
`mailboxes.uid_*`/`modseq` — только у IMAP. Побочный выигрыш: `CHECK (uid_validity IS NULL OR
uid_next IS NOT NULL)` не даёт сохранить полупустое состояние папки.

Почему у `outbox` есть `message_id_header` и отдельная таблица попыток: без заранее
сгенерированного `Message-ID` нельзя проверить, дошло ли письмо, а без журнала фаз нельзя
отличить «соединение упало до DATA» (безопасный повтор) от «упало после точки» (возможен
дубль). Подробности — §14.

Почему у `outbox` одна ссылка `raw_sha256`, а не отдельные ссылки на вложения: письмо
хранится в том виде, в каком уходит на сервер, — один MIME-блоб, внутри которого вложения
(§10.1). Значит и повтор, и «показать, что именно отправляли» работают с одним адресом:
`outbox.raw_sha256 → blobs.sha256`. Отдельная таблица `blob_refs` («кто на какой блоб
ссылается») рассматривалась и отклонена: она дублирует уже существующие колонки
`messages.blob_sha256` и `outbox.raw_sha256`, а GC пришлось бы учить третьему виду ссылок
ради двух строк кода. `ON DELETE RESTRICT` держит файл и от удаления, пока на него ссылается
запись в очереди; `raw_sha256` остаётся `NULL` только до сборки MIME, до первой попытки
(§14.1), то есть у записи `queued`/`drafts`.

Почему `blobs` — таблица, а не только файлы: подсчёт ссылок, поиск сирот, проверка
целостности (`size`) и место для будущего шифрования адресации. `ON DELETE RESTRICT` на
`messages.blob_sha256` означает: файл нельзя удалить, пока на него ссылается письмо, — GC
работает по таблице, а не по каталогу.

---

## 10. Хранилище тел писем и вложений

### 10.1 Модель

**Решение:** одно content-addressed хранилище на профиль, общее для всех аккаунтов; в нём лежат
письма целиком (`RFC822`), вложения из них извлекаются по требованию и не хранятся отдельно.

```
%APPDATA%/RustMail/blobs/<aa>/<sha256>     # aa — первые 2 символа хэша, без расширения
%APPDATA%/RustMail/tmp/                     # незавершённые записи (*.part)
```

Адрес блоба — `sha256` от сырых байт письма; путь **вычисляется** из него адаптером, в БД лежит
только хэш (`blobs.sha256`, `messages.blob_sha256`).

**Что было не так в 0.1 и почему это важно.** В документе одновременно были
`accounts/<account_id>/blobs/<ab>/<sha256>.eml` и заявление о дедупликации между аккаунтами.
Эти два утверждения несовместимы: каталог внутри аккаунта делает пространство имён частным,
и одно и то же письмо в двух аккаунтах — два файла. Дедупликация внутри аккаунта (одинаковое
письмо в двух папках) работала, между аккаунтами — нет. Пришлось выбирать, и выбран один
каталог: дедупликация возможна только в общем пространстве, а цена обособленности не нужна —
все данные и так принадлежат одному пользователю одного профиля.

Таблица `blobs` появилась по трём причинам: подсчёт ссылок без сканирования каталога,
поиск сирот, и **возможность переименовать файлы** (шифрование, §13.4) без изменения схемы
и без переписывания `messages`.

### 10.2 Что реально дедуплицируется

Честная оценка, чтобы не обещать лишнего:

- **Почему срабатывает:** одно и то же письмо, скачанное повторно (повторный полный синк,
  `UIDVALIDITY` сменился, переустановка папки) — байты идентичны, файл не пишется второй раз.
  Одно письмо в двух папках IMAP (копия `MOVE`/`COPY` на сервере) — обычно идентичные байты.
- **Почему почти никогда между аккаунтами:** каждый провайдер добавляет свои `Received:`,
  `X-Gm-*` и переупаковывает MIME. Одно письмо, пришедшее в Gmail и в Mail.ru, имеет разные байты
  и разные хэши — дедупликация тут не поможет и не должна.
- Вывод: дедупликация — это экономия на повторных загрузках и копиях внутри аккаунта, а не
  стратегия хранения. Поэтому она не влияет на требования к диску, но обязана быть корректной:
  два письма с одинаковым хэшем делят один файл, и удаление одного не должно ломать другое.

### 10.3 Запись: порядок, при котором авария безопасна

```
put(bytes) -> BlobRef { sha256, size }:
  1. sha = sha256(bytes)
  2. если файл существует и metadata.len() == bytes.len() -> вернуть BlobRef (без записи)
  3. tmp = tmp/<uuid>.part; write_all(bytes); file.sync_all()
  4. rename(tmp, blobs/<aa>/<sha>)            # атомарно в пределах тома NTFS
  5. в транзакции батча: INSERT INTO blobs(sha256,size,created_at) ... ON CONFLICT DO UPDATE
     SET orphan_since = NULL, verified_at = now
```

Порядок «файл → БД», а не наоборот, выбран сознательно:

- **Авария между 3 и 4** → остаётся `tmp/*.part`, при старте удаляется (возраст > 1 ч).
- **Авария между 4 и 5** → на диске есть файл, о котором БД не знает. Это безопасно: письмо,
  которое его потребует, получит его шагом 2. Сборка мусора (§10.5) такой файл удалит только
  по истечении окна в 24 ч.
- **Авария после 5** → строка есть, файл есть. Согласованно.
- Обратный порядок (сначала строка) давал бы худший класс ошибки: письмо, у которого «есть»
  блоб, но файла нет, — то есть битое письмо, а не лишний файл. Лишний файл стоит диска,
  битое письмо стоит доверия.

Запись блоба и вставка письма идут в **одной** транзакции шага 5: файл к моменту коммита уже
лежит на диске, значит `messages.blob_sha256` никогда не указывает в пустоту после коммита.

### 10.4 Чтение и целостность

- При открытии письма: `metadata.len()` сверяется с `blobs.size`. Несовпадение — дешёвый и
  надёжный признак обрезанного файла.
- Полная сверка `sha256` на каждом чтении не делается (это чтение всего файла ради проверки);
  она выполняется в фоновой «санитарной» задаче (несколько сотен файлов в сутки) и при любом
  подозрении на повреждение.
- Повреждённый блоб помечается `blobs.state='damaged'`, письмо показывает «тело недоступно,
  перезагрузить». Перезагрузка — обычный `fetch_message` + `put()`: запись идёт в новый файл,
  битый удаляется GC. Данные не теряются, потому что источник истины — сервер.
- `attachments` содержит только метаданные и `part_path` (`"1.2"`); байты материализуются
  во временный каталог в момент «Открыть/Сохранить как…», кэша вложений нет — он бы дублировал
  байты и убил дедупликацию.

### 10.5 Сборка мусора

Запускается при старте, затем раз в 24 ч, а также сразу после удаления аккаунта или папки
(в фоне, без блокировки UI):

1. **Пометить сирот:** `UPDATE blobs SET orphan_since = now WHERE orphan_since IS NULL AND NOT
   EXISTS (SELECT 1 FROM messages m WHERE m.blob_sha256 = blobs.sha256)
   AND NOT EXISTS (SELECT 1 FROM outbox o WHERE o.raw_sha256 = blobs.sha256)
   AND NOT EXISTS (SELECT 1 FROM draft_attachments d WHERE d.blob_sha256 = blobs.sha256)`.
   Три условия, а не одно: блоб письма живёт, пока на него ссылается либо принятое письмо,
   либо **письмо в очереди отправки**, либо **вложение черновика** (§14.10). Собранный MIME
   записи `queued`/`sending`/`sent`/`failed`/`canceled` может не иметь строки в `messages`
   вообще — без проверки `outbox` GC снёс бы единственную копию того, что человек отправил;
   без `draft_attachments` — файл, ещё не отправленный и не синхронизированный черновик.
2. **Удалить блобы-сироты старше окна:** возраст `orphan_since` > 24 ч → удалить файл, затем
   строку `blobs`. Окно защищает от гонки «файл записан → строка письма ещё в транзакции»
   (см. §10.3) и от «письмо пересоздаётся прямо сейчас».
3. **Подмести каталог:** файлы, которых нет в `blobs`, старше 24 ч → удалить; `tmp/*.part`
   старше 1 ч → удалить.
4. **Проверить целостность:** выборочная сверка `size`/хэша (§10.4).

Ссылки считаются по `messages.blob_sha256`, `outbox.raw_sha256` и
`draft_attachments.blob_sha256` (индекс `ix_messages_blob`), а
`ON DELETE RESTRICT` гарантирует, что GC не сможет удалить блоб, на который ссылается живое письмо
или запись очереди, даже при ошибке в коде сборки.

**Записи `uncertain` не удаляются никогда автоматически.** Пока запись в этом состоянии жива,
её `raw_sha256` и вложения внутри MIME доступны бессрочно: иначе через сутки после сбоя SMTP
пользователь открыл бы карточку «не удалось подтвердить отправку» и не смог ни сравнить письмо,
ни повторить отправку исходными байтами (§14.3). Поэтому для `uncertain` нет ни TTL, ни «срока
хранения», ни квоты: единственный путь к удалению — явное решение человека («Удалить из
очереди»), после которого запись уходит обычным порядком через шаг 1 (окно 24 ч сохраняется —
оно защищает от гонки, а не от пользователя).

### 10.6 Удаление аккаунта

1. Удаление секрета из Credential Manager (если не удалось — аккаунт помечается
   `is_enabled=0`, текст ошибки в лог, повтор при следующем старте: осиротевший токен хуже
   незакрытой строки).
2. `DELETE FROM accounts` — каскадом уходят `mailboxes`, `messages`, `message_labels`,
   `attachments`, `outbox`, `drafts`.
3. Блобы становятся сиротами; GC шагами 1–2 освобождает диск. Немедленное удаление файлов
   было бы быстрее, но требует «обратного» расчёта ссылок вручную — путь, на котором легко
   удалить чужой файл. Оставляем БД источником истины.
4. Отдельного «каталога аккаунта» больше нет — и это ещё один аргумент за общее хранилище:
   удаление аккаунта не может оставить после себя забытую папку с письмами.

### 10.7 Вложения при открытии

- «Открыть вложение» → разбор `.eml` (`mail-parser` по `part_path`) → запись во временный каталог
  с безопасным именем → `tauri-plugin-opener`. «Сохранить как…» → `dialog.save()` → потоковое
  копирование кусками, без загрузки гигабайта в память.
- Имена файлов санитизируются: вырезаем `\ / : * ? " < > |`, управляющие символы, обрезаем до
  120 символов, ведущие точки; расширению из письма не доверяем — сначала сохраняем, потом
  отдаём ОС (никакого `ShellExecute` над путём из письма).
- Временные файлы живут в `%TEMP%/RustMail/` и удаляются при закрытии письма и при старте.

**Почему не BLOB в SQLite:** письмо с вложением на 8 МБ даёт 8 МБ в одной страничной цепочке;
WAL при записи такого письма вырастает вдвое, `VACUUM` после удаления — секунды;
резервное копирование `VACUUM INTO` копирует всё, включая мегабайты base64.
**Почему не отдельные файлы на вложение:** их надо дедуплицировать, хранить связь «часть → файл»,
а при повторной загрузке письма — заново склеивать. Один `.eml` — одна операция записи,
одна проверка целостности. Цена: base64 внутри `.eml` даёт +33% размера на вложениях. Приемлемо;
при необходимости добавляется сжатие старых блобов (zstd) — оно ложится в тот же адаптер
`BlobStore`, потому что адрес и содержимое уже разделены.

Очистка: раз в сутки фоновая задача удаляет blob-файлы без ссылок из `messages`
(после `DELETE` письма) и записи `attachments` без родителя — через `ON DELETE CASCADE` они уходят сами.
Квота (`settings.max_cache_bytes`) — Этап 9, не раньше: сначала измеряем реальный прирост.

---

## 11. Полнотекстовый поиск

- Индексируется **извлечённый текст**, не HTML: `message_search.subject/sender/recipients/body`.
  HTML-теги в FTS5 — это мусорные токены и ложные совпадения по `<div>`.
- Токенайзер `unicode61 remove_diacritics 2` — корректно работает с кириллицей (регистр и
  диакритика), но не делает стемминг русского: «письма» не найдёт «письмо». Поэтому
  `prefix='2 4'` и поиск по префиксу (`письм*`) как основной режим для коротких запросов.
  Стемминг — осознанно не делаем: Snowball-токенайзера для русского в FTS5 нет, внешний
  стеммер — лишняя зависимость при сомнительном выигрыше.
- Запросы: `SELECT rowid, bm25(messages_fts) FROM messages_fts WHERE messages_fts MATCH ?`
  с `ORDER BY rank`, джойн к `messages` для фильтров (аккаунт, папка, даты, наличие вложений).
  Пользовательский ввод экранируется: каждая лексема в кавычки-фразу, операторы (`AND`, `OR`,
  `NOT`, `NEAR`) не передаются как есть — иначе `C++` и `"` ломают запрос.
- Синхронизация индекса: пишем в `message_search` и вызываем Insert/Delete-триггеры FTS5
  (стандартный паттерн внешней контентной таблицы); при `UPDATE` — delete+insert.
- Тело попадает в индекс при первом открытии письма или по фоновой задаче «проиндексировать
  последние N писем» (по умолчанию N = 5000 на аккаунт); статус — `messages.sanitizer_version = 0`
  означает «тело ещё не загружено». Это позволяет искать по уже виденному контенту сразу
  и не качать гигабайты на первом запуске.
- Опционально позже: `fts5(..., tokenize='trigram')` для поиска подстрокой (в т.ч. внутри слов);
  стоит ~3× индекса, поэтому только по флагу в настройках.

---

## 12. Безопасность HTML-писем

Конвейер: `RFC822 → mail-parser → html_safe (ammonia) → БД → iframe`.

1. **Санитизация в Rust, при приёме письма.** Политика `ammonia`:
   - разрешены `b i u s p br div span a img blockquote pre code ul ol li table thead tbody tr td th hr h1–h6 font center`;
   - у `a` — только `href` (схемы `http`, `https`, `mailto`), `target` не выставляем (переход перехватывает приложение, §12 п. 3);
   - у `img`: `src width height alt`; `src` для `http(s)` **удаляется** по умолчанию (внешние картинки не грузятся, см. п. 4); `cid:` заменяется на `data:` (≤ 64 КБ) либо на `http://rustmail-cid.localhost/<message_id>/<content_id>` для крупных картинок; `data:` разрешён только для `image/*`;
   - из `style` вычищаются `position`, `url(…)`, `@import`, `expression`, `behavior`;
   - `<script>`, `<iframe>`, `<object>`, `<embed>`, `<form>`, `<link>`, `<meta>`, обработчики `on*` — вырезаются целиком, теги-паразиты не оставляют текста.
   - Политика версионируется (`sanitizer_version`), при изменении правил — фоновая ре-санитизация из `.eml`.
2. **Изоляция при рендере.** `<iframe sandbox="allow-same-origin" srcdoc="…">`. Флаг
   `allow-same-origin` нужен ровно для одного: чтобы родитель мог поставить обработчик на
   документ письма (п. 3). Риск этого флага — «HTML письма исполняется в origin приложения» —
   снят тем, что исполняться нечему: `ammonia` вырезает `<script>`, `on*` и `<form>`, а CSP
   внутри `srcdoc` дополнительно запрещает скрипты:
   `<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data: http://rustmail-cid.localhost; style-src 'unsafe-inline'; script-src 'none'; form-action 'none'; frame-src 'none'; base-uri 'none'">`.
   `script-src 'none'` — вторая линия: даже если правило санитизации однажды ослабнут и в разметку
   попадёт `onclick`, он не выполнится. Высота iframe — `ResizeObserver` из родителя; при
   недоступности — фиксированная высота с прокруткой внутри.

   Документ целиком собирает Rust: `commands/html.rs::frame_document(title, body_html)` ставит
   `<meta>` с `FRAME_CSP` в `<head>` каждого документа, поэтому политика не может разойтись между
   письмом и фикстурой спайка, а фронтенд разметку не собирает вовсе. Просмотр письма получает
   готовый документ командой `message_body(id) -> MessageBodyView { id, subject, from, to, sent_at,
   text, html: Option<String>, attachments: Vec<String> }`: `html = None` означает «показать
   `text`», отдельного поля с CSP в контракте нет — она уже внутри документа (2.2.1).
   **Расхождение CSP (существовало до 2.2.1).** Кодовая политика `FRAME_CSP` короче целевой,
   описанной абзацем выше: в ней нет `http://rustmail-cid.localhost`, потому что вложения и
   `cid:`-картинки появляются на Этапе 5. Расхождение зафиксировано, а не устранено: правило
   «вырезать внешние картинки» делает политику безопаснее цели, а не слабее. При подключении
   вложений `img-src` расширяется вместе с решением Этапа 5.
3. **Ссылки: перехват в родителе, без custom-scheme и без скриптов в письме.**
   Решение в 0.1 (`rustmail-link://` + обработка навигации в Rust) **не работает**, и это
   проверено по исходникам, а не по догадке:
   - `wry` на Windows подписывается только на `NavigationStarting` (`src/webview2/mod.rs`),
     события `FrameNavigationStarting` не регистрирует вообще, а в WebView2 это разные события:
     первое — документ верхнего уровня, второе — фреймы;
   - кастомные схемы WebView2 не поддерживает: `wry` реализует их «обходом» — переписывает
     `scheme://…` в `http(s)://…` и перехватывает через `WebResourceRequested`. Значит неизвестная
     схема, оказавшаяся в `href` внутри iframe, для нас неотличима от неудачной загрузки — Rust
     о ней не узнает.
   Механика, которую принимаем:
   - после загрузки `srcdoc` родитель берёт `iframe.contentDocument` и вешает на него перехват
     в capturing-фазе: `click`, `auxclick` (средняя кнопка), `contextmenu`; обработчик берёт
     ближайший `a[href]`, вызывает `preventDefault()` и `invoke('open_link', { href, messageId })`;
   - клавиатура покрыта тем же путём: `Enter` на сфокусированной ссылке порождает `click`;
   - `target="_blank"` и `popups` отсечены санитайзером и `sandbox` без `allow-popups`;
   - backstop: на каждом событии `load` кадра сверяется `contentWindow.location.href`;
     если это не `about:srcdoc`, кадр пересоздаётся, инцидент пишется в лог. Так «просочившаяся»
     навигация не может увести окно в сеть;
   - в Rust команда `open_link` — единственная точка выхода наружу: `url::Url::parse`, allowlist
     схем `http`/`https`/`mailto`, отказ всему остальному (`javascript:`, `file:`, `data:`,
     `smb:`, `intent:`), показ полного адреса с punycode-хостом в диалоге подтверждения, и только
     потом `tauri-plugin-opener`. Ссылка из письма на входе в эту команду — недоверенные данные.
   **Временное отклонение (Этап 2, подэтап 2.1).** В текущем коде оба плагина не подключены:
   открытие адреса и нативное подтверждение реализованы напрямую через `windows-sys` 0.61.2 —
   `MessageBoxW` (`MB_YESNO | MB_DEFBUTTON2`, текст содержит полный адрес) и `ShellExecuteW`
   (`SW_SHOWNORMAL`), только под `#[cfg(windows)]`. Причина: необходимых crates нет в локальном
   offline-кэше, а загрузка с crates.io из среды разработки недоступна (§2, PROJECT_STATE §8).
   Отклонение временное и может быть пересмотрено при появлении доступа к crates.io: IPC-контракт
   команды `open_link` от реализации не зависит, заменяются только внутренние
   `platform::confirm`/`platform::open`. Требования этой точки (allowlist схем, userinfo,
   управляющие символы, подтверждение с полным адресом) выполняются одинаково при любой из двух
   реализаций.
   **Статус: не проверено.** Это единственное место в документе, где решение принимается по
   исходникам библиотек, а не по запущенному коду, поэтому на Этапе 2 первым делом идёт спайк
   (§19) с критериями приёмки: (1) клик по ссылке в кадре открывает диалог; (2)
   `contentDocument` не `null` на WebView2 в Tauri 2 под Windows 10 и 11; (3) `<a target=_blank>`
   не открывает новое окно; (4) `location.href` кадра остаётся `about:srcdoc`; (5) `Enter`
   на сфокусированной ссылке работает, средняя кнопка не навигирует; (6) `javascript:` и `file:`
   в `href` не доходят до обработчика.
   **План B, если спайк провалится** (нулевая зависимость от WebView2): при санитизации в Rust
   собирается `message_links` — список ссылок письма с подписями; панель «Ссылки в письме» над
   телом письма, открытие только из неё, а `<a>` в HTML остаются неинтерактивным текстом
   (`href` вырезан). Работает всегда, но хуже по UX — поэтому это план B, а не выбор.
   Побочно исправлено: inline-картинки `cid:` тоже были привязаны к кастомной схеме. Теперь
   `cid:` заменяется на `data:` (до 64 КБ на картинку, до 2 МБ на письмо), а сверх лимита —
   на `http://rustmail-cid.localhost/<message_id>/<content_id>`, который отдаёт зарегистрированный
   обработчик Tauri (это `http`-запрос, а не кастомная схема, — перехватывается штатно).
4. **Внешние картинки** — «Загрузить изображения» на конкретное письмо. Загрузка идёт из Rust
   (не из webview; ручной HTTP/1.1 на `rustls`, см. 0.12), с проверкой каждого адреса (SSRF:
   127.0.0.0/8, 10/8, 172.16/12, 192.168/16, 169.254/16, IPv6 loopback/link-local, `file:`,
   `localhost`/`.local`/`.internal`), лимитом 5 МБ на картинку, 20 картинок на письмо, до 3
   редиректов с повторной проверкой и таймаутом 10 с; байты отдаются в iframe как `data:` —
   трекер получает запрос из Rust, но не видит ни `User-Agent` письма, ни referer. Ограничение
   частоты 1 запрос/сек на хост не реализовано.
5. **CSP приложения** (`tauri.conf.json`): `default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; script-src 'self'; connect-src 'self' ipc: http://ipc.localhost`.
   Никаких `dangerousRemoteDomainIpcAccess`, никаких внешних доменов в `connect-src`: весь сетевой
   доступ — из Rust.

Почему не DOMPurify: он тоже нужен был бы (ammonia не знает про специфику DOM), но санитизация
обязана произойти до попадания контента в webview — иначе XSS уже случился. DOMPurify как второй
слой не добавляем: он не даёт ничего сверх iframe+csp при уже очищенном входе, но добавляет
зависимость и второй набор правил.

---

## 13. Аутентификация и секреты

### 13.1 Провайдеры и минимальные scopes

| Провайдер | Метод | Scopes | Примечание |
|-----------|-------|--------|------------|
| Gmail | OAuth 2.0 + PKCE, loopback | `https://mail.google.com/`, `openid`, `email` | Именно `mail.google.com` — единственный scope, дающий IMAP/SMTP через XOAUTH2; `gmail.readonly`/`gmail.modify`/`gmail.send` доступа к протоколам **не** дают. Больше ничего не просим — `gmail.labels`/`gmail.metadata` не нужны: метки читаются тем же scope |
| Outlook / Microsoft 365 | OAuth 2.0 + PKCE, loopback | `offline_access`, `https://outlook.office.com/IMAP.AccessAsUser.All`, `https://outlook.office.com/SMTP.Send`, `openid`, `profile`, `email` | Делегированные разрешения Exchange, а не Graph (`Mail.ReadWrite` не нужен: читаем по IMAP). Basic auth отключён Microsoft'ом |
| Mail.ru | пароль приложения (IMAP/SMTP) | — | OAuth Mail.ru требует регистрации приложения и не даёт ничего сверх; пользователь включает IMAP в веб-настройках |
| Прочие | пароль / пароль приложения | — | ручная настройка хоста/порта/TLS, кнопка «Проверить соединение» |

`openid email` у Gmail — только чтобы показать адрес аккаунта; при желании его можно убрать
и брать адрес из `users.getProfile` (1 unit) — тогда scope останется один. В коде читаем адрес
из профиля, поэтому лишних scope не требуется.

### 13.2 Реализация: крейт `oauth2`, свой код — только desktop-обвязка

Изменение против 0.1: пишем не свой PKCE-модуль, а используем `oauth2` 5.0.0.

| Что | Кто делает |
|-----|------------|
| `code_verifier`/`code_challenge` (S256), `state` в запросе | `oauth2` (`PkceCodeChallenge::new_random_sha256`, `AuthorizationRequest`) |
| Сборка authorize-URL, разбор callback, обмен кода, refresh, revoke, разбор ошибок token-endpoint (RFC 6749) | `oauth2` (`AuthorizationCodeRequest`, `RefreshRequest`, `StandardTokenResponse`) |
| `TcpListener` на `127.0.0.1:0`, приём одного `GET /callback`, HTML-ответ браузеру | свой код (~80 строк) |
| Открытие системного браузера, ожидание с таймаутом, закрытие слушателя | свой код |
| Проверка `state` (постоянное по времени сравнение), привязка токена к аккаунту | свой код |
| Запись в Credential Manager, обновление за 60 с до истечения | свой код |

Почему так: криптография PKCE, парсинг ответов и обработка ошибок протокола — стандартная часть,
где самодельный код даёт ошибки, невидимые в тестах (неверный base64url, отсутствующий `state`,
приём `error` как успеха). В библиотеке это покрыто тестами автора и годами использования.
Остаётся ровно та часть, которой в библиотеке быть не может: в desktop-приложении нет
`redirect_uri` на сервере и нет способа показать браузер — это наш код, и он проверяется
интеграционным тестом против локального фейкового OP (`wiremock`): полный цикл, отказ при
несовпадении `state`, таймаут браузера, ошибка `access_denied` в callback.

Порядок потока:

1. `TcpListener::bind("127.0.0.1:0")` → фактический порт; `redirect_uri` = `http://127.0.0.1:<port>/callback`
   (строка сохраняется: в token-запросе она должна совпадать с authorize байт в байт).
2. `oauth2`: PKCE S256 + `state` (32 случайных байта).
3. `tauri-plugin-opener` открывает системный браузер — встроенный webview Google для OAuth
   блокирует, и это правильно: пользователь видит настоящий адрес в адресной строке.
4. Слушатель ждёт один `GET /callback` (таймаут 5 мин; любой другой путь → 404; после ответа
   слушатель закрывается), `state` сравнивается постоянным по времени сравнением.
5. Обмен кода на токены через `oauth2`; `refresh_token` → Credential Manager
   (`keyring`, service `rustmail:<account_id>`, пользователь `oauth`); `access_token` — только
   в памяти аккаунт-актора.
6. Отзыв при удалении аккаунта — best effort `revoke`, затем удаление записи из хранилища.

Правила хранения: пароли и токены — только Credential Manager, в SQLite лежит лишь `secret_ref`.
Если запись в хранилище недоступна (политика домена, испорченный профиль) — аккаунт помечается
`needs_reauth`, интерфейс просит авторизоваться заново, приложение не падает.

### 13.3 Внешние ограничения OAuth, которые надо знать заранее

- **Gmail: верификация приложения.** `https://mail.google.com/` — restricted scope. В статусе
  `Testing` работает до 100 тестовых пользователей, но **refresh-токен живёт 7 дней**, то есть
  каждую неделю нужно заново входить в браузере. Для нормальной работы приложение должно пройти
  верификацию Google (для restricted scope — с обоснованием использования и, как правило,
  проверкой безопасности). Это организационная задача, а не архитектурная; до её решения
  недельный цикл переавторизации — ожидаемое поведение, а не баг.
- **Entra ID.** Приложение регистрируется как native/public client с платформой
  «Mobile and desktop applications» и redirect `http://localhost` (порт игнорируется системой).
  `client_id` — не секрет, он в настройках; `client_secret` для desktop-flow не используется
  (PKCE его заменяет). Refresh-токен скользящий: при неактивности дольше ~90 дней потребуется
  повторный вход.
- **Loopback-слушатель** — не веб-сервер: только `127.0.0.1` (не `0.0.0.0`), один запрос,
  автозакрытие. Это исключает прослушивание порта другими процессами дольше, чем нужно.
- Токен в браузере не показывается и в буфер обмена не попадает; callback-страница — статичный
  HTML без вывода параметров (код не отражается в ответе, чтобы не утёк через историю браузера).

### 13.4 Модель угроз локального хранения и путь к шифрованию

Согласовано: SQLCipher сейчас не включаем. Но отсутствие шифрования — это осознанное решение
с известными границами, поэтому оно фиксируется здесь, а не подразумевается.

**Активы:** тела писем и вложения, метаданные (адреса, темы, время), черновики,
токены доступа и refresh-токены, пароли приложений.

| # | Угроза | Что реально возможно | Защита сейчас | Остаточный риск |
|---|--------|----------------------|---------------|-----------------|
| L1 | Другой пользователь того же ПК, гость | Профиль лежит в `%APPDATA%` пользователя, ACL NTFS наследуется: без прав администратора файлы не читаются | ACL профиля; данные не пишутся в общие каталоги | Администратор ПК; снятая копия профиля; выключенный BitLocker при краже диска |
| L2 | Вредоносный процесс от имени того же пользователя | Читает БД, блобы **и** Credential Manager: DPAPI привязан к пользователю, не к процессу | Нет технической защиты | **Нулевая.** Шифрование без мастер-пароля эту угрозу не закрывает — это ключевое ограничение модели |
| L3 | Синхронизация профиля (OneDrive Known Folder Move), резервные копии | Письма уезжают в облако пользователя | `%APPDATA%` не входит в KFM по умолчанию; предупреждение в настройках, если путь профиля оказался внутри синхронизируемого каталога | Пользователь сам включает синхронизацию |
| L4 | Форензика, снапшоты, неочищенный диск | Данные в открытом виде | Тела не логируются; временные копии удаляются при старте; профиль удаляется штатно при деинсталляции (опция) | Следы в кэше ОС/файловой системы |
| L5 | Плечо, скриншоты, уведомления | Тема и отправитель видны в тосте | Настройка «не показывать текст уведомлений» | Не защищено, если включено |
| L6 | Вредоносное письмо | Не исполняется: `ammonia` + CSP `script-src 'none'` + `sandbox` без скриптов; вложения не ассоциируются с ОС | §12 целиком | Ошибка в правилах санитизации или в политике CSP |
| L7 | Плохой или подменённый сервер, MITM | Перехват протокола | Строгая проверка TLS-сертификата, без «принять сертификат» по умолчанию; токены — OAuth | Пользователь может вручную включить отключение проверки (осознанный флаг, только с предупреждением) |
| L8 | Утечка через логи и паники | Тела, токены в логе | Собственный `Debug` у `Credentials`/`OAuthTokens`; тест, падающий при появлении секрета в `tracing` | Неизвестные пути (сторонние крейты) — минимизируются отсутствием тел в `Display` |

**Что не защищено сейчас, прямым текстом:** файлы блобов, `rustmail.db` и FTS-индекс лежат
в открытом виде; токены защищены только DPAPI; смысл шифрования в будущем — L1/L3/L4 (вынос
диска, копия профиля, снапшот), а не L2.

**Как добавить шифрование позже, не перестраивая хранилище** — четыре ограничения, которые
соблюдаются уже сейчас:

1. **Путь к файлу не вычисляется вне адаптера.** Ни один модуль, кроме `BlobStore`, не склеивает
   `blobs/<aa>/<sha>`. Поэтому имя файла можно заменить на `HMAC-SHA256(k_name, sha256)` —
   шифрованный вариант не должен раскрывать равенство блобов и не должен давать офлайн-атаку
   «есть ли у меня этот документ» по хэшу. Адрес — первичный ключ таблицы `blobs`, а не имя файла.
2. **`key_version`** появится в `blobs` и в заголовке `rustmail.db` (таблица `meta`), чтобы
   ротация ключа шла построчно, без остановки приложения и без перезаписи всего разом.
3. **БД:** SQLCipher подключается через тот же пул sqlx (`PRAGMA key` при открытии); включение —
   миграция через backup API с бэкапом и проверкой `PRAGMA integrity_check`, обратимая до
   удаления бэкапа. `PRAGMA cipher_migrate` не используется (необратим на старых версиях).
4. **Ключ — за отдельным портом** (`KeyProvider`), сейчас это no-op. Варианты позже: DPAPI+TPM,
   либо пароль пользователя (Argon2id) с ключом только в памяти. Важно понимать: вариант
   «DPAPI без пароля» даёт L1/L3/L4 и **не** даёт защиты от L2 — то есть от вредоноса в сессии
   пользователя. Если цель — L2, нужен мастер-пароль, и тогда его понадобится вводить при старте.

Что нельзя менять позже, иначе шифрование превратится в переделку: не полагаться на «имя файла =
sha256» в коде и тестах; не искать письма по файловой системе (поиск только через БД и FTS);
не материализовывать тела во временные файлы дольше, чем на время открытия вложения;
не хранить тела где-либо ещё (кэшей, экспортов по умолчанию нет).

---

## 14. Отправка писем и черновики

### 14.1 Сборка и хранение письма

- Все провайдеры: `lettre` (SMTP), TLS — `tls-rustls`, аутентификация — `Credentials` (пароль)
  либо `XOAUTH2` (Gmail/Outlook; access token берётся из аккаунт-актора).
- `OutgoingMessage` лежит в `outbox.payload` (JSON) и содержит всё, что нужно и для отправки,
  и для показа: `To`/`Cc`/`Bcc`, тема, plain-текст, HTML, список вложений (имя, `Content-Type`,
  размер, откуда брать байты), `In-Reply-To`/`References`, аккаунт и признак «нужна копия
  в Отправленные». `Bcc` в MIME не попадает (§14.5), но хранится: иначе повтор из `uncertain`
  отправит письмо не тому кругу адресатов.
- MIME собирается из `payload` **один раз** — до первой попытки — и целиком пишется в
  content-addressed хранилище (`blobs/<aa>/<sha256>`, адрес в `outbox.raw_sha256`) в порядке
  §10.3: сначала файл во `tmp/`, `fsync`, затем строка в `blobs`, только потом переход
  `queued → sending`. Отправка читает файл потоком, письмо не держится в памяти.
- `Message-ID` генерируется нами **до** отправки и сохраняется в `outbox.message_id_header`;
  `In-Reply-To`/`References` — из исходного письма. `Message-ID` заранее — не косметика:
  только по нему можно проверить судьбу письма (§14.3).
- **Письмо неизменяемо после сборки.** Повтор из `uncertain` отправляет те же байты из
  `raw_sha256`: ни тема, ни текст, ни вложения, ни `Message-ID` не пересобираются. Это снимает
  целый класс расхождений («в журнале одно, на сервере другое») и стоит нам одного лишнего
  файла на письмо — тот же файл, что уже нужен для дедупликации (§10.2).
- Следствие для памяти и диска: `raw_sha256` появляется только перед первой попыткой, поэтому
  запись в `queued`, ещё ни разу не отправленная, блоба не занимает — сборка идёт в момент,
  когда воркер берёт письмо, а неудачная сборка возвращает запись в `queued` с `last_error`.

### 14.2 Автомат состояний

```
                 ┌──────────┐   воркер взял    ┌──────────┐
   создать  ───► │  queued  │ ───────────────► │ sending  │
                 └──────────┘                  └────┬─────┘
                      ▲                             │
     4xx / обрыв до DATA│                        │ 250 после точки
      (безопасный повтор)│                        ▼
                      │                        ┌──────┐
                      └────────────────────────│ sent │
                                               └──────┘
                           5xx (окончательный отказ)
                              └──────────────► ┌────────┐
                                               │ failed │
                                               └────────┘
                    обрыв/таймаут ПОСЛЕ точки
                              └──────────────► ┌───────────┐
                                               │ uncertain │──► §14.3
                                               └───────────┘
                                                      │ повтор только по кнопке
                                                      │ (user_retry, тот же Message-ID)
                                                      └──────► sending
```

| Переход | Условие | Действие |
|---------|---------|----------|
| `queued → sending` | `send_at <= now`, нет другой отправки по аккаунту | **в одной транзакции**: строка `outbox_attempts` (`phase='connecting'`, `trigger='auto'`, снимок `message_id_header`, `pid`) + `state='sending'`. Нет строки журнала — нет попытки (проверка при старте, §14.4). Одно соединение на аккаунт |
| `sending → sent` | SMTP `250` после точки | `state='sent'`, `confirmed_by='smtp'`, `sent_copy` по §14.5 |
| `sending → failed` | SMTP `5xx` (550, 552, 554…) | без автоповтора: это отказ, а не сбой. Текст сервера — в `last_error`, показывается пользователю |
| `sending → queued` | SMTP `4xx`, ошибка соединения/аутентификации **до** DATA, таймаут до DATA | экспоненциальный backoff с джиттером, максимум 5 попыток |
| `sending → uncertain` | ошибка/таймаут **после** того, как тело и завершающая точка записаны | `uncertain_since`, `probe_state='never'`; автопроверка через 60 с (§14.3); **никакого автоповтора** |
| `uncertain → sending` | **только** нажатие «Повторить отправку» после предупреждения | `trigger='user_retry'`, новая строка `outbox_attempts`, тот же `raw_sha256`, тот же `message_id_header`; предыдущая история не трогается |
| `uncertain → sent` | найдена серверная копия (`confirmed_by='server_copy'`) или человек нажал «Подтвердить отправку» (`confirmed_by='user'`) | `sent_copy` пересчитывается по §14.5; это разные факты, и UI их различает (§14.7) |
| `uncertain → canceled` | «Удалить из очереди» | только по явному решению человека; блоб освобождается обычным GC (§10.5) |
| `failed → sending` | человек нажал «Повторить отправку» у `5xx` | тот же механизм, что у `uncertain`, без предупреждения о дубле (письмо отклонено сервером до DATA) |
| любой → `canceled` | пользователь отменил, пока письмо не ушло | в `sending` отмена невозможна — только через §14.3 |

Два запрета, которые держат эту схему: **`uncertain` не переходит в `failed`** (отсутствие копии
ничего не доказывает) и **`uncertain` не переходит в `sending` сам** (ни по таймеру, ни при
старте приложения, ни после «проверки не удалось»).

Правило, ради которого всё это: **`uncertain` не повторяется автоматически.** В SMTP нет ключа
идемпотентности, и повтор после принятого письма даёт дубль у получателя — это хуже, чем
задержка на минуту и вопрос пользователю.

### 14.3 «Результат неизвестен»: как отличить от обычного сбоя

Наивное «ошибка = неизвестно» не годится: тогда каждый обрыв сети до `MAIL FROM` и каждая
неверная аутентификация требовали бы решения пользователя. Поэтому фаза протокола
**записывается заранее**, и от неё зависит трактовка.

Механика (по публичному API `lettre`, `src/transport/smtp/client/connection.rs`:
`command()`, `message_iter()`, `read_response()`):

1. `MAIL FROM` → `250` → `phase='mail_from'`;
2. `RCPT TO` для каждого получателя → `phase='rcpt_to'`; все `5xx` → `failed` (окончательно),
   часть `4xx` → `queued` (сервер просит подождать);
3. `DATA` → `354` → `phase='data_prompt'`;
4. тело + завершающая точка → `phase='body_sent'` **перед** записью (журнал намерения),
   затем `message_iter()`, который пишет тело, точку и только потом читает ответ;
5. `250`/`251` → `phase='reply_received'`, `result='accepted'` → `sent`.

Тонкость, из-за которой нельзя просто «поймать ошибку `message_iter`»: метод пишет тело,
завершающую точку и читает ответ внутри одного вызова — ошибка не говорит, дошла ли точка.
Решение: тело подаётся итератором из двух элементов — `[body, &[]]`. Когда итератор запросил
**второй** (пустой) элемент, тело уже записано и сброшено. С этого момента любая ошибка —
`uncertain`: точка могла уйти. Ошибка до запроса второго элемента — `connection_lost` до конца
DATA, и это безопасный повтор: сервер, не получивший точку, транзакцию не завершает и письмо
не принимает (гарантия самого протокола).

Разбор ответов:

| Что произошло | Классификация |
|---------------|---------------|
| `4xx` до DATA | `transient` → `queued` |
| `5xx` в любой фазе | `rejected` → `failed` |
| обрыв/TLS-ошибка до `body_sent` | `connection_lost` → `queued` |
| обрыв/TLS-ошибка/таймаут на `body_sent` | `uncertain` |
| `421` (сервис закрывается) после точки | `uncertain` — сервер мог успеть принять |
| ответ не пришёл в таймаут 60 с после точки | `uncertain`, **не** `failed` |

**Проверка результата** (`delivery_probe`, только для `uncertain`; автоматически запускается
ровно один раз — через 60 с после перехода в `uncertain`, — а по кнопке «Проверить наличие
копии» — в любой момент):

| Провайдер | Как проверяем | Стоимость |
|-----------|---------------|-----------|
| Gmail | `users.messages.list(q="rfc822msgid:<наш Message-ID>")` — Gmail индексирует `Message-ID`; копия в Sent/All Mail появляется только у реально отправленного письма | 5 units |
| IMAP с автосохранением в Sent | `UID SEARCH HEADER Message-ID "<id>"` в папке «Отправленные»; свой `APPEND` мы ещё не делали, значит найденная копия — доказательство, что сохранил сервер | один запрос |
| IMAP без автосохранения | проверка невозможна: письмо в Sent не попадает ни при каком исходе | — |

**Достоверность проверки определяется, а не настраивается вручную.** После первой подтверждённой
отправки (`250` после точки) клиент через 30 с ищет письмо по `Message-ID` в папке `sent`;
`APPEND` (§14.5) выполняется **после** этой проверки, поэтому найденная копия — серверная,
а не наша. Результат пишется в `accounts.server_saves_sent` (`NULL` = неизвестно, `0`/`1`)
и используется в следующих `delivery_probe`. Так не надо спрашивать пользователя и не надо
верить настройке вслепую: `NULL` трактуется как «проверка недоступна» — самый безопасный случай.

Итог проверки пишется в `outbox.probe_state`/`probe_at` и **не меняет состояние** — кроме одного
случая, найденной копии:

| Результат | `probe_state` | Состояние `outbox` | Что видит человек (§14.7) |
|-----------|---------------|--------------------|---------------------------|
| копия найдена | `found`, `confirmed_by='server_copy'` | `sent`, `sent_copy=2` (копия уже есть — второй `APPEND` не нужен) | «Сервер сохранил копию письма» — это подтверждение **принятия сервером**, а не доставки адресату |
| копия не найдена | `not_found` | остаётся `uncertain` | «Копия не найдена. Это не доказывает, что письмо не отправлено» |
| проверить нельзя | `unavailable` | остаётся `uncertain` | «Проверка недоступна для этого сервера» |

**`not_found` не переводит письмо в `failed` и не считается доказательством неотправки.** Причин
четыре, и все они не про письмо, а про сервер: индекс Gmail обновляется с задержкой; IMAP-сервер
может не сохранять копию в «Отправленные» вовсе; шлюз может переписать `Message-ID` при передаче;
папка может называться иначе или не иметь флага `\Sent`. Поэтому «не найдено» — это информация
к размышлению для человека, а не вердикт машины. Единственный безопасный вывод из `not_found` —
«мы всё ещё не знаем», и он оставляет запись в `uncertain` бессрочно (§10.5).

Автопроверка **не повторяется**: ни по таймеру, ни при старте приложения — иначе письмо, которое
человек сознательно оставил нерешённым, показывало бы «проверяем…» вечно. Кнопка «Проверить
наличие копии» доступна в любой момент, сколько бы времени ни прошло.

**Повторная отправка — только по решению человека.** Кнопка «Повторить отправку» показывает
предупреждение дословно:

> Не удалось установить, было ли письмо принято сервером.
> Повторная отправка может привести к получению дубликата.

Что происходит при подтверждении:

- отправляется **сохранённый MIME** из `outbox.raw_sha256` — те же байты, те же получатели,
  те же вложения, тот же `Message-ID`; ничего не пересобирается (§14.1);
- новая строка `outbox_attempts` (`trigger='user_retry'`) создаётся **в той же транзакции**, что
  и переход `uncertain → sending`; сведения о предыдущих попытках не удаляются и не правятся
  (`uncertain_since`, `probe_state`, `probe_at` остаются как были);
- `confirmed_by` сбрасывается в `NULL` до нового результата — старое подтверждение к новой
  попытке не относится;
- новое письмо не создаётся: это та же запись `outbox`, тот же логический объект.

**Одинаковый `Message-ID` не гарантирует защиты от дубликата.** Дедупликацию по `Message-ID`
делают не все серверы, а промежуточные шлюзы и рассылочные сервисы могут её не делать вовсе;
кроме того, после повтора у получателя окажутся два письма с одинаковым `Message-ID`, и это
само по себе нарушает цепочки в его почтовом клиенте. Поэтому повтор — осознанный выбор человека,
а не «безопасная операция»: предупреждение выше говорит именно об этом, а не о формальности.

Последнее слово оставляем человеку осознанно: технически вопрос неразрешим — только отправитель
и получатель знают, дошло ли письмо.

### 14.4 Восстановление после перезапуска и аварийного завершения

При старте, до запуска воркера, выполняется `maintenance::recover_outbox()` — читает `outbox`
со `state='sending'` и последнюю попытку:

| Состояние на диске | Что значит | Действие |
|--------------------|------------|----------|
| `phase ∈ {connecting, greeting, auth, mail_from, rcpt_to, data_prompt}` | процесс умер до записи тела и точки → сервер письмо не принял | `queued`, попытка инкрементируется, backoff не растягивается |
| `phase='body_sent'`, `result IS NULL` | процесс умер между записью тела и ответом | `uncertain`, `uncertain_since=now`, запускается `delivery_probe` |
| `phase='body_sent'`, `result='accepted'` | письмо принято, но `sent` не успели записать (падение между ответом и коммитом) | `sent`, затем `sent_copy` по §14.5 (идемпотентно) |
| `phase='reply_received'`, `result` пуст | ответ получен, но не разобран (падение в обработчике) | `uncertain` — консервативно |
| `pid` жив и это мы | такого быть не должно | запись пропускается с предупреждением в лог |

Ключевое свойство: восстановление **не отправляет** ничего само. Оно только приводит состояние
в соответствие с журналом фаз, а решение об отправке принимает либо безопасный повтор
(когда доказано, что точка не ушла), либо человек (§14.3). Поэтому перезапуск приложения
посреди отправки не может породить дубль.

Порядок записи — часть контракта, а не деталь реализации: строка `outbox_attempts` и переход
`→ sending` коммитятся **одной транзакцией**, до открытия SMTP-соединения. Отсюда инвариант,
который проверяется при старте: `state='sending'` без строки попытки в журнале невозможен; если
такая запись всё же найдена, она не отправляется, а возвращается в `queued` с предупреждением
в лог. Обратное тоже верно: попытка без записи в `outbox` не начинается — обрыв приложения
между «начал отправку» и «записал, что начал» даёт ровно тот случай «тело и точка не ушли»,
который безопасно повторить.

Записи в `uncertain` восстановление **не трогает вообще**: ни по возрасту, ни по числу попыток,
ни по результату автопроверки. Они уходят из `uncertain` только двумя путями — найденная копия
(`sent`, `confirmed_by='server_copy'`) или действие человека (`sent` с `confirmed_by='user'`,
`sending` по кнопке повтора, `canceled`), см. §14.3.

Дополнительно при старте: `.part`-файлы блобов старше 1 ч удаляются, `drafts` восстанавливаются
из `drafts.payload` (§14.6), зависшие `sending` без попыток в журнале трактуются как `queued`
(см. выше), а записи `queued`, у которых `raw_sha256` ещё `NULL`, просто собираются заново при
первом взятии воркером.

### 14.5 Копия в «Отправленные»

- Только после `sent` (`sent_copy=0 → 1`): `APPEND` с флагом `\Seen` в папку с ролью `sent`.
  Идемпотентность — по `sent_copy`: повторный `APPEND` после падения между `sent` и `APPEND`
  делается один раз, и только если копия не найдена по `Message-ID` (дешёвая проверка вместо
  возможного дубля в «Отправленных»).
- Gmail: `sent_copy=2` — копию создаёт сам Gmail, наш `APPEND` дал бы второе письмо в треде.
- Если копия не удалась (IMAP отклонил `APPEND`, нет прав на папку) — письмо всё равно `sent`;
  ошибка видна в журнале и в статусе аккаунта, но **не** переводит письмо обратно в `failed`.

### 14.6 Черновики

- Черновики: отдельная таблица `drafts` (в `outbox` только готовые к отправке сообщения —
  у них разный жизненный цикл и разные права). Тело черновика пишется в `drafts.payload` (JSON)
  с автосохранением через 3 с после последнего ввода и при закрытии окна; вложения — ссылки на
  временные файлы в `drafts/` профиля, при отправке они переносятся в blob-хранилище.
  Синхронизация с серверным Drafts (IMAP `APPEND` в `\Drafts`) — опционально, по флагу аккаунта.
- Никакого «тихого» повтора после сбоя TLS-сертификата: ошибка показывается пользователю явно
  и никогда не классифицируется как `transient`.

### 14.7 Состояния отправки в интерфейсе

Пользователь не видит внутренних `state`/`confirmed_by` — он видит одну строку статуса и набор
действий. Все подписи живут в `strings.ts` (§12), здесь — их смысл и то, что нельзя писать.

| Внутри | Пользователю | Действия в карточке |
|--------|--------------|---------------------|
| `queued` | «В очереди» + время отправки | «Отменить» |
| `sending` | «Отправляется» | нет: отмена в этой фазе невозможна (§14.2) |
| `uncertain`, `probe_state='never'` | «Не удалось подтвердить отправку» + «Не удалось установить, было ли письмо принято сервером» | «Проверить наличие копии», «Подтвердить отправку», «Повторить отправку», «Оставить как есть» |
| `uncertain`, `probe_state='not_found'` | то же + «Копия не найдена. Это не доказывает, что письмо не отправлено» | те же четыре |
| `uncertain`, `probe_state='unavailable'` | то же + «Проверка недоступна для этого сервера» | «Подтвердить отправку», «Повторить отправку», «Оставить как есть» («Проверить наличие копии» задизейблена с подсказкой) |
| `sent`, `confirmed_by='smtp'` | «Принято сервером отправки» | «Открыть копию в Отправленных» (если `sent_copy≠2`) |
| `sent`, `confirmed_by='server_copy'` | «Сервер сохранил копию письма» | то же |
| `sent`, `confirmed_by='user'` | «Отправка подтверждена вами» | то же |
| `failed` | «Не отправлено: сервер отклонил письмо» + код и текст сервера | «Повторить отправку», «Удалить из очереди» |
| `canceled` | «Отменено» | «Удалить из очереди» |

Правила формулировок:

- Слова «Доставлено» нет ни в одном состоянии: ни `250`, ни копия в «Отправленных» не означают,
  что письмо дошло до адресата. Максимум, что мы знаем, — «сервер принял» или «сервер сохранил
  копию».
- «Подтвердить отправку» — решение человека, а не показание сервера. В истории попыток и в
  карточке оно помечено отдельно (`confirmed_by='user'`) и не сливается с `server_copy`:
  человек, вернувшийся к письму через неделю, должен видеть, кто именно сказал «отправлено».
- «Проверить наличие копии» — не подтверждение и не опровержение: три исхода подписаны как в
  таблице, и `not_found` прямо назван недоказательным (§14.3).
- Предупреждение у кнопки повтора берётся из §14.3 дословно, а не пересказывается на каждом
  экране по-своему.
- «Оставить как есть» ничего не пишет в БД: запись остаётся `uncertain` бессрочно, пока человек
  не решит иначе (§10.5). Никаких «напомнить позже» и автоудаления нет.

### 14.8 Реализовано в Этапе 6.3: фактические контракты SMTP-отправки

Реализация проще проектной очереди §14.1–14.7: письмо отправляется синхронно из открытого
редактора, БД исходящих операций нет. Ниже — то, что есть в коде сейчас.

**Слои и типы** (все имена из кода; `crates/rustmail-core`, если не указано иное):

- Порт исходящего транспорта — `ports/mail.rs`, trait `MailTransport`:
  `send(config, credentials, envelope, raw) -> CoreResult<DeliveryOutcome>` и
  `verify(config, credentials) -> CoreResult<()>`. Типы `SmtpConfig { host, port, security,
  username }` (security — `ImapSecurity`, те же `tls`/`starttls`, что у IMAP), `SmtpCredentials
  { username, password }`, `OutboundEnvelope { from, recipients }` — получатели SMTP-конверта
  (To + CC + BCC, включая скрытых), `DeliveryOutcome::{Delivered, Indeterminate { detail }}`.
  Порт не зависит от lettre — под другие провайдеры (Gmail API и т. п.) добавляется свой
  адаптер того же трейта.
- SMTP-адаптер — `adapters/smtp.rs` (`SmtpTransport`): lettre 0.11 + `tokio1-rustls`; для
  `tls` — implicit TLS, для `starttls` — STARTTLS, проверка сертификата обязательна в обоих
  режимах, plaintext-соединения нет. AUTH PLAIN/LOGIN. Ошибки классифицируются в `CoreError`:
  TLS-рукопожатие → `Tls`, отклонённые учётные данные → `Authentication`, код 5xx →
  `Protocol`, обрыв соединения → `Connection`. Перед передачей письма выполняется
  `test_connection` — его ошибка всегда означает «письмо ещё не отправлялось», поэтому повтор
  безопасен. Обрыв после начала передачи (`DATA`) не различим от отказа — возвращается
  `DeliveryOutcome::Indeterminate`.
- Сервис — `services/mail_send.rs`, `MailSendService { transport, secrets, accounts,
  mailboxes, append }`. Публичный API: `set_smtp_settings`/`smtp_setup` (конфиг и секрет
  аккаунта), `validate(&OutgoingInput) -> OutboundMail`, `send(&OutgoingInput) -> SendReport`.
- MIME — `adapters/smtp.rs::build_mime`: заголовки From/To/Cc/Subject (RFC 2047 для
  не-ASCII), при text+html — `multipart/alternative` (plain + html), при одном — единственная
  часть. BCC в заголовки не пишется — скрытые получатели попадают только в конверт
  `OutboundEnvelope`. Санитизация HTML перед сборкой — `adapters/mime.rs::sanitize_html`.
  Лимит размера готового письма — 20 МиБ (`MAX_MESSAGE_BYTES`), превышение — `Invalid`.

**Валидация** (`MailSendService::validate`, до сети): адрес отправителя и получателей —
`valid_email` (ровно один `@`, непустые local/domain, без пробелов и управляющих символов —
защита от CRLF-инъекций в заголовки); тема и имя отправителя — `valid_header_text` (без
CR/LF); хотя бы один получатель из To/CC/BCC (`«не указан ни один получатель»`); есть text
или html (пустой html заменяется на текст, сгенерированный из HTML, и наоборот); отсутствие
SMTP-настроек (`«SMTP-настройки аккаунта не заданы»`) или секрета (`«пароль SMTP не задан»`)
— `CoreError::Invalid`. Аккаунт обязан существовать.

**Результат отправки** — `SendReport`:

- `Sent { message_id, copy }` — SMTP подтвердил приём; `copy: SentCopy::{Saved, Failed {
  reason }, NoSentFolder}` — итог независимого APPEND копии.
- `Indeterminate { message_id, detail }` — соединение оборвалось после начала передачи;
  письмо могло быть принято. Пользователю показывается отдельное предупреждение; сервис
  повторную отправку не выполняет никогда — решение за человеком. Автоматических повторных
  отправок в реализации нет ни для одного исхода.
- `Err` — письмо точно не отправлено (ошибка соединения/TLS/авторизации/сервера); можно
  повторить из UI.

**Копия в «Отправленных»** — независима от отправки: после `Delivered`
`MailSendService::save_sent_copy` через порт `ports/imap.rs::ImapAppend` (реализация —
`adapters/imap::ImapClient::append`, `APPEND` в папку) кладёт готовое MIME-письмо в папку
роли `sent`. Успех SMTP не зависит от этого шага: ошибка APPEND (сеть, нет папки, нет
IMAP-секрета) возвращает `SentCopy::Failed`/`NoSentFolder` внутри `SendReport::Sent` и не
меняет результат отправки; повторной отправки при этом нет — копия просто не сохранена.
Повторного APPEND с проверкой дубликатов по `Message-ID` (§14.5) нет: копия пишется один
раз, при ошибке остаётся несохранённой.

**SMTP-конфигурация и секрет**: колонки `accounts.smtp_host/smtp_port/smtp_security/
smtp_username/smtp_auth` (миграция `0007_smtp_settings.sql`; `smtp_auth` — только
`'password'`, OAuth не реализован). Пароль никогда не пишется в SQLite: отдельный секрет
`smtp_secret_ref(account_id)` = `rustmail-smtp:<account_id>` в SecretStore
(`ports/secrets.rs::SecretStore`, адаптеры `adapters/secrets.rs` — Windows Credential
Manager и `MemorySecretStore` для тестов), независимый от IMAP-секрета
`rustmail:<account_id>`; удаляется вместе с аккаунтом. `AccountService::set_smtp_settings`
валидирует host/port/security/username, пустой пароль сохраняет прежний секрет. В IPC
пароль не возвращается — только признак `has_password`.

**IPC и UI** (`crates/rustmail-app/src/commands/mail_send.rs`): команды `set_smtp_settings`,
`verify_smtp_settings` (транспортный `verify` — проверка соединения без записи в БД),
`send_message` (`OutgoingInput` → `SendReport`). Frontend: `types.ts`/`api.ts` — типы и
обёртки; `mailSend.ts` — преобразование модели редактора в `OutgoingInput`;
`AccountManager.svelte` — форма SMTP; `Composer.svelte` — кнопка «Отправить» с состоянием
«Отправляю…», панель успеха с итогом копии, отдельное предупреждение для
`Indeterminate` и ошибка для `Err`.

**Обновление после отправки (0.29)**: `services/mail_send.rs::refresh_after_send` для
`SendReport::Sent { copy: SentCopy::Saved }` вызывает `SyncService::sync_account` — одна
инкрементальная синхронизация аккаунта по курсорам папок (без полной загрузки тел и вложений).
Ошибка синхронизации логируется и возвращается отдельно, `SendReport` не меняется, SMTP и
APPEND не повторяются; если блокировка синхронизации занята, обновление пропускается. После
этого IPC `send_message` отправляет событие `account-synced` (`{ accountId }`), по которому
`App.svelte` перечитывает папки, счётчики и открытую папку из БД. С версии 0.30 обновление
после отправки выполняется в отдельной фоновой задаче: `send_message` возвращает `SendReport`
сразу после SMTP + APPEND, задача берёт общую блокировку синхронизации (если занята — пропускает
обновление) и после завершения отправляет `account-synced`. Этапы логируются в цель
`rustmail::perf` полями в миллисекундах. `SyncService::sync_account`
перед обходом папок обновляет их список через `ImapProbe` (`LIST`, upsert сохраняет курсоры и
счётчики), затем синхронизирует содержимое каждой папки, включая новые (например, «Спам»).
`sync_mailbox` остаётся синхронизацией одной папки и не считается синхронизацией аккаунта.

**Границы реализации** (не описывать как существующие): исходящей очереди, таблиц `outbox`/
`drafts`, автосохранения черновиков, OAuth/XOAUTH2, повторов и
probe-состояний §14.2–14.7 нет.

---

### 14.9 Реализовано в Этапе 6.4: фактические контракты системы черновиков

**Хранение.** Миграция `0008_drafts.sql` пересоздаёт неиспользованную таблицу `drafts` из
`0001_init.sql` с явными колонками: `id` (uuid v7), `account_id` (FK → `accounts` с
`ON DELETE CASCADE`), `message_id` (стабильный RFC Message-ID серверной копии), `to_addr`/
`cc_addr`/`bcc_addr` (JSON-массивы адресов), `subject`, `body`, `body_html` (NULL для
`text`), `body_format` (`text`/`html`), `remote_uid`, `remote_uid_validity`, `remote_key`,
`last_sync_at`, `sync_error`, `created_at`, `updated_at`; индексы
`ix_drafts_account(account_id, updated_at DESC)` и `ix_drafts_message_id`. Метаданные вложений
черновика — в отдельной таблице `draft_attachments` (§14.10).

**Порты и сервисы.** `ports::DraftRepo` (реализация `adapters::sqlite::drafts` на
`SqlitePool`): `get`, `list_by_account`, `upsert`, `update_content`, `delete`,
`mark_synced`, `set_sync_error`. `save` при обновлении сохраняет `id`, `message_id` и
серверные метаданные (старый `remote_uid` нужен, чтобы удалить устаревшую копию при следующей
синхронизации). `DraftService` (`services/drafts.rs`) — локальная запись всегда источник истины
и сохраняется первой; `sync_to_server` — необязательный best-effort шаг через `ImapAppend`
(папка Drafts ищется по SPECIAL-USE `\Drafts`, fallback — верхнеуровневая папка с именем
`drafts`/`черновики`, что нужно для Mail.ru): возвращает `DraftSyncState::Synced`,
`LocalOnly { reason }` (нет папки, подключения или сервер не сообщил UID) или
`Failed { reason }`; ошибка пишется в `sync_error` и не удаляет локальный черновик. При
повторной синхронизации старая серверная копия удаляется по UID (дубликатов нет); `delete`
удаляет запись локально и best-effort удаляет серверную копию.

**Автосохранение.** `src/lib/draftAutosave.ts` (`DraftAutosave`): debounce 800 мс в
`Composer.svelte`; одновременно выполняется не более одного сохранения, изменения, пришедшие
во время сохранения, досылаются следующим запросом; устаревший результат не применяется
(`Composer` сверяет `currentDraftId` и состояние отправки); ошибка видна пользователю и
повторяется при следующем изменении; `flush()` используется перед отправкой и закрытием
(при ошибке закрытие не происходит молча), `cancel()` — при отмене/удалении. После локального
сохранения через 1,5 с планируется `sync_draft` с тем же ID.

**IPC-команды** (`crates/rustmail-app/src/commands/drafts.rs`): `list_drafts`, `get_draft`,
`save_draft`, `sync_draft`, `delete_draft`. `DraftView.synced_to_server` = есть `remote_uid`
и нет `sync_error`.

**Отправка.** `send_message(request, draft_id)` (`commands/mail_send.rs`) удаляет черновик
только при `SendReport::Sent` (SMTP принял письмо); при ошибке SMTP, неопределённом
результате (`Indeterminate`) и ошибке удаления черновик остаётся локально. Composer передаёт
ID, захваченный после `flush()` перед отправкой.

**Интерфейс.** Список черновиков — `DraftListView.svelte` (папка «Черновики» со счётчиком);
открытие/продолжение редактирования и удаление — в `Composer.svelte` и `App.svelte`. В
`MessageViewer.svelte` рядом с «В архив» добавлена кнопка «Удалить» (только для обычных
папок: скрыта в корзине и черновиках; в спаме и архиве доступна). Она вызывает
`runBulk("trash")` → `move_messages` (перенос в корзину, не безвозвратное удаление), защищена
от повторного нажатия (`bulkBusy`), при ошибке показывает `bulkError`/частичный успех
`bulk.partialMoved`, после успеха `reloadAccounts(true)` обновляет список, счётчики и
открытую панель.

**Ограничения.** Автосинхронизация серверных правок черновиков (IMAP-копии, созданной не в
RustMail) не реализована: синхронизация односторонняя (локально → APPEND в Drafts). Reply/Forward
и очередь отправки по-прежнему не реализованы; вложения черновиков реализованы (§14.10).


### 14.10 Реализовано в Этапе 6.5: фактические контракты вложений при отправке

**Схема.** Миграция `0009_draft_attachments.sql` создаёт таблицу `draft_attachments`:
`id` (INTEGER PRIMARY KEY, автоприращение), `draft_id` (FK → `drafts`, `ON DELETE CASCADE` —
удаление черновика удаляет его вложения, в том числе серверным путём ошибки APPEND),
`blob_sha256` (ссылка на блоб в BlobStore), `file_name`, `mime_type`,
`size` (`CHECK (size >= 0)`), `created_at`; ограничение
`UNIQUE (draft_id, blob_sha256, file_name)` исключает дубликат одного файла с одним именем
в черновике на уровне БД; индекс `ix_draft_attachments_draft(draft_id)`. Содержимое файла
в БД не хранится — только content-addressed блоб `blobs/<aa>/<sha256>` (§10.3).

**Сервис.** `DraftAttachmentService` (`services/draft_attachments.rs`) — вход `add(draft,
IncomingAttachment { file_name, claimed_mime, reader })` с потоковым чтением файла из диалога:
- лимиты проверяются до чтения содержимого: `MAX_ATTACHMENT_BYTES` — 15 МБ на файл,
  `MAX_ATTACHMENTS_PER_DRAFT` — 20 файлов, `MAX_TOTAL_BYTES` — 20 МБ суммарно на черновик
  (согласовано с лимитом письма SMTP ~35 МБ с base64 и лимитом Mail.ru);
- файл потоково пишется в `BlobStore` (sha256), `BlobRepo::upsert` идемпотентно регистрирует
  метаданные и снимает метку сироты, `DraftRepo::insert_attachment` создаёт строку;
- дубликат (тот же блоб и имя в этом черновике) возвращает уже существующую запись — второй
  блоб не создаётся;
- имя файла и MIME определяет backend: `sanitize_file_name` (без пути, управляющих символов,
  до 200 знаков; path traversal невозможен по построению), `detect_mime` — по расширению
  (внутренняя таблица), подсказка frontend — вторична, нераспознанное —
  `application/octet-stream`;
- `list(draft_id)` и `remove(draft_id, attachment_id)`; удаление убирает строку, блоб
  становится сиротой и удаляется GC после окна 24 ч (§10.5), файл остаётся доступен, пока
  вложение существует.

**IPC и интерфейс.** Команды `attach_draft_file`, `list_draft_attachments`,
`remove_draft_attachment` (`commands/drafts.rs`); в `api.ts` — `attachDraftFile`
(`Array.from(bytes)` через IPC), `listDraftAttachments`, `removeDraftAttachment`. В
`Composer.svelte` — кнопка «Прикрепить файл» (мультивыбор и добавление порциями), чипы
вложений с именем, типом (`attachmentTypeLabel`) и размером (`format.ts`), удаление, счётчик
суммарного размера и ошибки лимитов до вызова backend.

**Отправка.** `send_message(request, draft_id)` (`commands/mail_send.rs`) до SMTP читает
вложения черновика из `BlobStore` в `OutboundAttachment`; отсутствующий блоб →
`CommandError::new("blob_missing", …)`, письмо не отправляется, черновик с вложениями
сохраняется. MIME (`adapters/smtp.rs::build_mime`): без вложений — как в §14.8
(`multipart/alternative` для text+html, одиночная часть для одного режима); с вложениями
внешняя часть всегда `multipart/mixed`: тело — `multipart/alternative` (text+html) или
одиночная часть `text/html` / `text/plain`, а каждое вложение — отдельная часть с
`Content-Disposition: attachment` и закодированным именем (lettre, RFC 2047/2231; Unicode-имена
безопасны). BCC в заголовки письма не попадает. Пустой файл (0 байт) отправляется как обычная
часть.

**Ошибки и жизненный цикл.** Черновик и его вложения удаляются только при подтверждённой
отправке (`SendReport::Sent`); при ошибке SMTP, `Indeterminate` или ошибке удаления черновик
с вложениями остаётся локально и доступен для повторной отправки. Вложения переживают
перезапуск: метаданные в SQLite, содержимое — в блобе на диске. Блоб вложения — активная
ссылка для GC (§10.5); при удалении аккаунта вложения уходят каскадом с черновиками,
блобы — через GC.

**Тесты** (`crates/rustmail-core/tests/accounts.rs`, `maintenance.rs`, `repositories.rs`;
`tests/compose.test.ts`): добавление/удаление/дедупликация и восстановление после перезапуска
БД (`draft_attachments_add_dedupe_remove_and_restore_after_restart`), лимиты размера, количества
и суммы, пустой файл; MIME с вложениями (`mail_send_mime_mixed_with_attachments_keeps_alternative_and_hides_bcc`);
ошибка отправки сохраняет черновик с вложениями (`mail_send_failure_keeps_draft_and_its_attachments`);
GC держит блоб вложения (`draft_attachment_blob_is_referenced_until_attachment_removed`);
фронтенд-хелперы `attachmentTypeLabel`/`attachmentsTotalSize`/`mergeAttachment`.

**Ограничения.** Лимит письма SMTP (~35 МБ MIME с base64) — вложения суммарно свыше него
отклонятся сервером; прогресс передачи отдельных файлов и возобновление не реализованы;
инлайновые (inline) изображения в HTML-теле при отправке не поддерживаются (CID не
подставляется); вложения черновика не синхронизируются на сервер до отправки (черновик в IMAP
APPEND-ится без вложений).


### 14.11 Реализовано в Этапе 6.6: ответы и пересылка (Reply / Reply All / Forward)

- **Схема.** Миграция `0010_draft_reply.sql`: `drafts.in_reply_to TEXT` (Message-ID исходного
  письма) и `drafts.references_header TEXT NOT NULL DEFAULT '[]'` (JSON-массив цепочки).
  Применённые миграции не менялись. Черновик обычного письма/пересылки имеет `in_reply_to = NULL`
  и пустой список references.
- **Модель и защита от header injection.** `Draft`/`DraftContent` и `OutgoingInput`/`OutboundMail`
  получили `in_reply_to: Option<String>` и `references: Vec<String>`. Единственный допустимый
  формат — `normalize_message_id`: `<local@domain>`, длина 5..998, без пробелов, управляющих
  символов, вложенных `<>` и второго `@`. `DraftService::save` и `MailSendService` отклоняют
  невалидные значения (`CoreError::Invalid`), т.е. заголовки никогда не берутся из
  произвольного текста. `build_mime` ставит `In-Reply-To`/`References` через типизированные
  заголовки lettre (`header::InReplyTo`, `header::References`) только при наличии значений;
  для Forward они не выставляются.
- **Данные исходного письма.** `message_body` (`commands/messages.rs`) дополнительно отдаёт
  `rfc_message_id` и `html_fragment` (уже санитизированный ammonia `body.html_safe` без
  iframe-обёртки). Frontend использует `html_fragment` только как содержимое `<blockquote>`;
  сырой `text` экранируется. Цепочка References исходного письма не хранится в SQLite — для
  ответа References = `[Message-ID оригинала]`; при отсутствии Message-ID поля остаются пустыми.
- **Frontend.** `compose.ts`: `buildReplyDraft` (Reply / Reply All / Forward), `withSubjectPrefix`,
  `quotePlainText`/`quoteHtml`, `forwardPlainText`/`forwardHtml`, `normalizeMessageId`/
  `normalizeReferences`; `ComposeDraft`/`OutgoingMessage` несут `inReplyTo`/`references`, которые
  сохраняются в черновике через `draftToContentInput` и восстанавливаются `draftFromDraftView`
  (цитата не добавляется повторно). `MessageViewer.svelte` — кнопки «Ответить / Ответить всем /
  Переслать» (`onreply`); `App.svelte` открывает существующий `Composer` с пропом
  `initialDraft`; `Composer` переиспользует прежние автосохранение, отправку и удаление черновика.
- **Ограничения.** Вложения при Forward не переносятся (только текст/санитизированный HTML).

### 14.12 Реализовано в Этапе 6.7: рассылки, безопасная отписка, блокировка отправителей

- **Схема.** Миграция `0011_newsletters.sql` добавляет в `messages` колонки `list_id`,
  `list_name`, `unsub_https`, `unsub_mailto`, `unsub_one_click`, `list_archive`,
  `is_newsletter`, `newsletter_version`, индексы `idx_messages_newsletter_list(account_id,
  list_id)` и `idx_messages_newsletter_sender(account_id, from_addr)`, а также таблицу
  `blocked_senders(account_id, email, created_at, PRIMARY KEY(account_id, email), FK → accounts
  ON DELETE CASCADE)`. Применённые миграции не менялись; старые письма получают
  `newsletter_version = 0` и переразбираются лениво при открытии.
- **Классификация.** `adapters/newsletter.rs` — чистый разбор сырых List-* заголовков
  (`RawListHeaders` → `classify` → `NewsletterMeta`) с разворачиванием folding, лимитом длины и
  отсечением управляющих символов. `List-Unsubscribe` разбирается в HTTPS/mailto; `one_click`
  выставляется только при наличии `List-Unsubscribe-Post` и валидного HTTPS-адреса. Письма с
  `List-ID` или подтверждающими bulk-сигналами помечаются как рассылка, обычная переписка —
  нет. `NewsletterMeta` сохраняется в `messages` (`MessageRepo`), фильтрация писем рассылки —
  `count_by_newsletter`/`list_by_newsletter` по нормализованному `list_id`, при его отсутствии
  fallback по точному `from_addr`.
- **Отписка.** `services/unsubscribe.rs` строит `UnsubscribePlan` из сохранённых метаданных
  (`https_url`, `mailto`, `one_click`), не доверяя сырому MIME. `adapters/https.rs` реализует
  One-Click RFC 8058: только HTTPS-домен, только публичные IP после DNS-резолва, без cookie,
  URL не логируются и не покидают модуль; 2xx — `ok`, таймаут/обрыв после отправки —
  `uncertain`, отказ — `failed`. Редиректы 3xx обрабатываются ограниченно (этап 6.7.1, §14.13). Открытие HTTPS-ссылки и mailto происходит только
  после явного подтверждения в диалоге `MessageViewer.svelte`; `newsletter_open_mailto`
  вызывает `open_mailto_confirmed` только по кнопке диалога. Если способа отписки нет, UI
  показывает подсказку `newsletter.unsubUnavailable`.
- **Блокировка.** `adapters/sqlite/blocked.rs` и `commands/newsletter.rs`: `block_sender`,
  `unblock_sender`, `list_blocked_senders`. Хранится только нормализованный точный адрес — один
  адрес не блокирует домен; блокировка локальная (письма не удаляются, на сервер ничего не
  отправляется). `message_body` отдаёт `newsletter` и `sender_blocked`. В
  `AccountManager.svelte` — панель «Заблокированные»: список загружается при открытии
  настроек, обновляется при раскрытии и после разблокировки, показывает адрес и дату,
  пустое состояние, загрузку, ошибку, подтверждение разблокировки (`role="alertdialog"`) и
  блокирует повторное нажатие.
- **Ограничения.** Блокировка не влияет на доставку писем сервером и не фильтрует список
  писем в SQLite автоматически — она отражается меткой «Заблокирован» в просмотрщике; массовой
  блокировки домена нет намеренно.

### 14.13 Реализовано в Этапе 6.7.1: настройки приватности и редирект One-Click

- **Хранение настроек.** Миграция не нужна: используется существующая таблица `settings`
  (`adapters::sqlite::settings`, `SettingsRepo`), сервис `services/settings.rs`, IPC
  `get_app_settings` / `set_app_settings`. Поля: `one_click_confirm: bool` (по умолчанию
  `true`), `auto_load_images: bool` (по умолчанию `false`). Обе настройки общие для всех
  аккаунтов и переживают перезапуск; нормализация на фронте — `normalizeAppSettings`
  (`src/lib/privacySettings.ts`).
- **Редирект One-Click (`adapters/https.rs`).** `exchange_stream` для 2xx по-прежнему
  возвращает результат после строки статуса, а для 3xx дочитывает заголовки (лимит 8 КБ) и
  извлекает `Location`. Чистая функция `evaluate_redirect` (статус, `Location`, исходный URL,
  хост, порт) разрешает один шаг только при 307/308 на тот же хост и порт по `https`, без
  userinfo и управляющих символов. `post_one_click_with_timeout` при разрешённом редиректе
  заново выполняет `parse_target`, DNS-резолв с проверкой публичности всех адресов, TLS и
  отправляет новый POST в пределах общего таймаута 10 с; ответ на втором шаге 3xx даёт
  `redirected` без третьего запроса. Коды ошибок: `redirected`, `redirect_insecure`,
  `redirect_cross_domain`, `http_status` и сетевые. Диагностика — `RedirectInfo { status,
  scheme?, host? }`, путь, query и токены наружу не выходят. HTTP, другой домен, 301/302/303,
  другой порт, отсутствие `Location` — отказ без повторного POST; cookie и `Authorization` не
  отправляются.
- **Поток отписки.** `services/unsubscribe.rs` формирует `OneClickOutcome { status, code,
  http_status, redirect? }`. `MessageViewer.svelte`: кнопка «Отписаться» открывает диалог,
  при `one_click_confirm = true` POST уходит только после подтверждения в диалоге (или через
  открытие сайта), при `false` — сразу по нажатию (`initialUnsubscribeAction`). Открытие
  письма, синхронизация и фоновые задачи POST не вызывают: единственная точка вызова
  `newsletterOneClick` — `runOneClick`. Успех показывается только при `status = ok` (2xx);
  при отказе редиректа UI предлагает открыть сайт отписки вручную.
- **Загрузка изображений.** `shouldAutoLoadImages(settings, has_remote_content, view)`
  определяет автозагрузку внешних изображений в HTML-виде; CID-вложения встраиваются в HTML
  backend как `data:` и от настройки не зависят, при выключенном или заблокированном
  содержимом внешние запросы не выполняются.
- **UI.** Раздел «Приватность» в `AccountManager.svelte` — две карточки в адаптивной сетке
  (`repeat(auto-fit, minmax(260px, 1fr))`): «Подтверждение One-Click отписки» (подпись и
  чекбокс в одной строке, пояснение ниже) и «Внешние изображения» (компактные радиокнопки-
  чипсы, пояснение и отдельное предупреждение в акцентной плашке). Текст пояснений 13 px,
  `--text-muted`; предупреждение — `--text` на `--accent-soft` с левой акцентной полосой.

### 14.14 Реализовано в Этапе 8.1: фоновая синхронизация (без IMAP IDLE)

- **Слои.** Вся логика — в `rustmail-core::services::background_sync`; `rustmail-core`
  не зависит от Tauri. Svelte-компоненты в синхронизации не участвуют.
- **Трейты.** `SyncAccountDirectory::syncable_accounts()` (реализация для `AccountRepo`:
  только `is_enabled`, интервал из `accounts.sync_interval_s`, по умолчанию 15 мин,
  границы 60 с … 6 ч) и `BackgroundSyncExecutor::run_account_sync(&str)` (реализация для
  `SyncService` — вызывает существующий `sync_account`, второй путь получения писем не
  создаётся; курсоры `last_uid`/UIDVALIDITY/UIDNEXT/CONDSTORE не затрагиваются).
- **Цикл.** Тик 15 с; список аккаунтов перечитывается каждый тик, поэтому добавленные
  аккаунты подхватываются, а удалённые/отключённые исключаются из расписания.
  Синхронизация последовательная: за один тик выполняется не более одной операции,
  следующий аккаунт выбирается с наименьшим `next_due`. Новый аккаунт получает паузу
  `initial_delay` (5 с). Параллельные синхронизации исключены и расписанием, и
  блокировкой. `try_start()` допускает единственный запуск менеджера на приложение.
- **Координация с ручными командами.** `SyncCoordinator` (`services/sync_coordinator.rs`)
  — одна эксклюзивная блокировка на приложение с источником `Manual`/`Background`.
  Её использует `StorageState.sync` в `rustmail-app`: ручные `sync_mailbox`,
  `sync_account`, операции IMAP в `messages.rs` и фоновое обновление после отправки
  (`mail_send.rs`) берут `SyncSource::Manual` и при занятой блокировке возвращают
  `sync_busy`; фоновый менеджер при занятой блокировке молча пропускает тик. UI не
  ждёт фоновую синхронизацию: блокировка только немедленно отказывает в конкурирующей
  операции. `SyncPermit` освобождает блокировку в `Drop`, включая отмену будущего.
- **Ошибки и таймауты.** На аккаунт — `tokio::time::timeout` (10 мин). `sync_account`
  возвращает `Ok` даже при полном отказе всех папок — это трактуется как временная
  ошибка. Временные (`Connection`, `Tls`, `Protocol`, `Database`, `Storage`,
  `BlobCorrupted`, `Integrity`, таймаут) повторяются с паузой `retry_base * 2^(n-1)`,
  но не более `retry_max` (1 → 30 мин); постоянные (`Authentication`, `Secret`,
  `Invalid` и др.) — сразу `retry_max`; `NotFound` убирает аккаунт из расписания.
  Курсоры при ошибках не сбрасываются: их двигает только успешная синхронизация папки.
- **Сон Windows.** Если тик занял ≥ `wake_gap` (120 с), менеджер считает это
  пробуждением: сбрасывает счётчики ошибок и назначает `next_due` с разбросом
  `resume_stagger` (3 с × индекс), чтобы аккаунты не стартовали пачкой.
- **Завершение.** `request_shutdown()` через `watch`-канал: цикл выходит на ближайшем
  ожидании, активная синхронизация отменяется через `tokio::select!` (пропуск
  освобождается), после выхода `finished` становится `true` (`wait_finished`).
  В Tauri менеджер живёт в `StorageState.background_sync`; `setup::on_setup` создаёт его
  и запускает `run()` через `tauri::async_runtime::spawn`; `lib.rs` на
  `RunEvent::Exit` вызывает `request_shutdown()` без блокировки выхода.
- **Уведомление frontend.** Уведомитель (колбэк из ядра) в `setup.rs` отправляет
  существующее событие Tauri `account-synced` (`AccountSynced { accountId }`) только
  при изменениях (`stored/fetched/deleted > 0`). Постоянного потока событий нет:
  максимум одно событие на изменившийся аккаунт за интервал. `App.svelte` уже слушает
  `account-synced`, игнорирует чужой аккаунт и вызывает `reloadAccounts(true)`, который
  обновляет папки/счётчики/список и сохраняет выбранную папку и письмо; черновик не
  затрагивается.
- **Логи.** `tracing`: `account = acct-xxxxxxxx` (`anonymize_account`, хеш
  идентификатора), `duration_ms`, `stored`, `fetched`, `folders_total`, `folders_failed`,
  `error_kind` (`error_kind(&CoreError)`, без текста ошибки), `retry_in_ms`,
  `result` (`ok`/`error`/`timeout`/`folders_failed`). Имена папок, пароли, токены и
  содержимое писем не логируются.
- **Нагрузка.** Блокирующие IMAP-операции и разбор MIME уже выполняются в
  `spawn_blocking` внутри `adapters/imap` и `services/sync.rs`; менеджер лишь
  последовательно вызывает существующий сервис, не дублирует синхронизацию занятого
  аккаунта и ограничивает частоту повторов.
- **Тесты.** `crates/rustmail-core/tests/sync.rs`, модуль `background_sync` (9 тестов) и
  юнит-тест `SyncCoordinator`.
- **Не реализовано:** IMAP IDLE, Windows-уведомления, отдельная панель настроек
  интервала (используется разумный интервал по умолчанию и существующее поле
  `accounts.sync_interval_s`).

### 14.15 Реализовано в Этапе 8.2: IMAP IDLE

- **Протокол.** Свой IMAP-клиент `adapters/imap/proto.rs` дополнен командами
  `idle_begin`/`idle_poll`/`idle_done` (RFC 2177): `<tag> IDLE` → `+ idling` →
  чтение untagged строк с учётом таймаута сокета (`IdleEvent::{Changed, Other,
  ServerEnded, Timeout}`) → `DONE` → отмеченный ответ. `Changed` — строки
  `* N EXISTS|RECENT|EXPUNGE|FETCH`; `* OK ...` (keepalive) — `Other`; `* BYE` —
  ошибка соединения. Поддержка сервера определяется по `CAPABILITY` после LOGIN
  (`capabilities_support_idle`).
- **Порт и адаптер.** `ports/imap.rs`: `ImapIdle::idle_cycle(IdleWatchRequest)`
  (`endpoint`, `credentials`, `mailbox_remote_key`, `max_idle`, `poll_timeout`,
  `cancel: Arc<AtomicBool>`), `IdleCycleOutcome::{Finished{notified}, Unsupported}`.
  `adapters/imap/mod.rs`: `ImapClient::idle_cycle` в `spawn_blocking` — LOGIN,
  CAPABILITY (нет `IDLE` → `Unsupported`), SELECT INBOX (`find_by_role("inbox")`),
  сокетный таймаут чтения `poll_timeout`, IDLE до уведомления, `max_idle` (25 мин
  < 29 мин RFC) или `cancel`, затем DONE и LOGOUT. Письма IDLE не получает.
- **Watcher.** `services/idle_watcher.rs`: один `IdleWatcher` на приложение
  (`try_start`); тик 30 с сверяет включённые аккаунты (`IdleAccountSource`;
  реальная реализация `SqliteIdleAccountSource` — `is_enabled`, `SecretStore`,
  роль `inbox`) и держит не более одной последовательной задачи на аккаунт
  (наблюдается только INBOX — отдельное соединение на папку не создаётся).
- **Координация.** Уведомление → `ExecutorSyncTrigger::run_sync`: ожидание
  `SyncCoordinator::try_acquire(Background)` шагами по 2 с (не более 5 мин) и
  один вызов `BackgroundSyncExecutor::run_account_sync` (тот же `SyncService::sync_account`,
  что у фонового менеджера и ручных команд). Параллельной синхронизации и очереди
  повторов нет: во время синхронизации IDLE-соединение закрыто, следующее
  уведомление придёт только после нового подключения. После синхронизации watcher
  сразу снова входит в IDLE. Периодическая синхронизация этапа 8.1 остаётся
  резервным механизмом без изменений.
- **Надёжность.** Нет `IDLE` в CAPABILITY → лог `fallback to periodic sync`,
  аккаунт помечается `dormant` (повторных попыток до перезапуска нет).
  Ошибки соединения/TLS/протокола/таймаут/аутентификации → экспоненциальный
  backoff 5 с → … → 10 мин (`retry_delay` из `background_sync`), лог
  `reconnect scheduled`; пауза ≥ 120 с (сон Windows) сбрасывает счётчик.
  `stop_account(id)` (`commands/accounts.rs`, удаление) и исчезновение аккаунта из
  включённых на тике останавливают задачу через флаг `cancel` (цикл завершает IDLE
  в пределах `poll_timeout`). `request_shutdown()` вызывается на `RunEvent::Exit`.
- **Интеграция.** `setup::on_setup` создаёт watcher в `StorageState.idle_watcher`
  и запускает `run()` через `tauri::async_runtime::spawn`; `lib.rs` на выходе
  вызывает `request_shutdown()`. Frontend не менялся — обновления приходят через
  существующее событие `account-synced` от фонового менеджера.
- **Логи.** `tracing`: `IDLE started`, `IDLE notification received`, `IDLE finished`,
  `reconnect scheduled`, `fallback to periodic sync`, `error_kind`, обезличенный
  `account`; без паролей, токенов и содержимого писем.
- **Тесты.** Юнит-тесты в `proto.rs` (CAPABILITY, IDLE begin/poll/done, разбор
  событий) и 11 тестов `idle_watcher_tests` в `crates/rustmail-core/tests/sync.rs`
  (мок-транспорт, реальные `SyncCoordinator` и `BackgroundSyncManager`):
  Unsupported + периодический fallback, уведомление, объединение при занятом
  координаторе, истечение ожидания, reconnect, backoff, остановка аккаунта,
  отключение через reconcile, shutdown, ошибка аутентификации, перезапуск цикла
  без уведомления. Реальная сеть для `cargo test` не требуется.
- **Не проверено:** реальная работа IDLE с Mail.ru в Windows-приложении.

### 14.16 Реализовано в Этапе 8.3: системные уведомления Windows о новых письмах

- **Разделение слоёв.** `crates/rustmail-core/src/services/notifications.rs` не знает о Tauri
  и Windows: `select_notifiable_keys` отбирает ключи писем, `NotificationGate` (ёмкость
  1024, вытеснение самых старых) отбрасывает повторы, `NewMailNotifier` передаёт
  `NewMailEvent` в трейт `NewMailSink` (`async fn show(&self, event) -> Result<(), String>`).
  `crates/rustmail-app/src/notifications.rs` реализует `TauriMailSink`.
- **Отбор.** Кандидаты собираются в `SyncService::sync_mailbox` только для папки с ролью
  `inbox` и только при инкрементальной синхронизации (`last_uid.is_some()` и UIDVALIDITY
  не менялась). `select_notifiable_keys` исключает прочитанные письма и письма старше
  24 часов. Ключ — `account_id:mailbox_id:uid_validity:uid`. Первичная загрузка,
  смена UIDVALIDITY, повторный FETCH и обновление флагов ничего не сохраняют как новое и
  уведомлений не дают.
- **Триггеры.** `SyncService::sync_account_notifying` вызывает уведомитель в конце
  синхронизации; его используют `impl BackgroundSyncExecutor` (фоновая синхронизация и
  IDLE через `ExecutorSyncTrigger`). Ручной `sync_account` (кнопка «Обновить», IPC
  `sync_account`) уведомлений не отправляет. `SyncSummary::new_inbox_keys` имеет
  `#[serde(skip)]` и в IPC не попадает.
- **Дедупликация.** Один `Arc<NewMailNotifier>` в `StorageState` (создаётся в `setup.rs`)
  общий для фоновой синхронизации и IDLE. Повторный ключ (например, гонка фонового
  цикла и IDLE) отбрасывается `NotificationGate`; ручная синхронизация ключи не пополняет,
  но и не дублирует — письмо уже сохранено и в следующий FETCH не попадёт.
- **Неблокирующий показ и ошибки.** `TauriMailSink::show` сразу возвращает `Ok(())` и
  ставит задачу через `tauri::async_runtime::spawn`: чтение настройки
  `notifications.new_mail` (таблица `settings`, по умолчанию `true`), затем
  `spawn_blocking` с WinRT `ToastNotificationManager::CreateToastNotifierWithId(identifier)`
  (`ToastGeneric`, XML экранируется). Перед показом поток инициализирует COM
  (`CoInitializeEx(MTA)` и парный `CoUninitialize`), затем `register_app_id` создаёт или
  обновляет ярлык `%APPDATA%\Microsoft\Windows\Start Menu\Programs\RustMail.lnk` с
  `PKEY_AppUserModel_ID = identifier` (`IShellLinkW`, `IPropertyStore`, `IPersistFile`,
  `SHChangeNotify(SHCNE_ASSOCCHANGED)`): без зарегистрированного ярлыка Windows 10/11
  подавляет тост обычного Win32-процесса. Логируются `ToastNotifier.Setting()` (в т.ч.
  `DisabledForApplication`/`DisabledForUser`/`DisabledByGroupPolicy`), факт вызова и
  результат `Show`; успешный HRESULT означает лишь приём тоста платформой, не показ.
  Ошибки настроек/тоста — только `tracing::warn!`, синхронизация и курсор `last_uid` не
  зависят от показа. В `NewMailNotifier` ошибка sink также логируется и не пробрасывается.
- **Диагностика.** Логи без содержимого писем и адресов: `info` «обнаружены новые письма
  для уведомления» (core `sync.rs`), `debug` фильтра (прочитанные/старые/повторы),
  `info` «письма прошли фильтр уведомлений» и «уведомление принято к отправке», `info`
  состояния Windows и вызова/результата `ToastNotification.Show`, `warn` при ошибке.
- **Приватность.** `NewMailEvent` содержит только `account_id`, `account_email`,
  `new_count`; заголовок `RustMail`, текст — «Новое письмо · <email>» или
  «Новых писем: N · <email>». Тема, отправитель и тело письма в уведомление не попадают.
- **Зависимости.** Крейт `windows` 0.62.2 уже присутствовал в `Cargo.lock` (через Tauri);
  в `rustmail-app` добавлен как прямая цель `cfg(windows)` с фичами `Data_Xml_Dom`,
  `Foundation`, `UI_Notifications`, `Win32_UI_Shell`, `Win32_UI_Shell_PropertiesSystem`,
  `Win32_System_Com`, `Win32_System_Com_StructuredStorage`, `Win32_System_Variant`,
  `Win32_Storage_EnhancedStorage`, `Win32_Storage_FileSystem` (та же версия 0.62.2,
  `Cargo.lock` не менялся). `tauri-plugin-notification` не использован: его нет в
  офлайн-кэше Cargo.
- **Ограничения.** Уведомления показываются только для роли `inbox`; на не-Windows сборках
  `show_toast` возвращает ошибку и логирует её; ярлык меню «Пуск» создаётся при первом
  показе, клик по тосту пока не фокусирует окно; показ подавляется параметрами Windows
  (фокус-режим, отключённые уведомления) — это видно в логе по `ToastNotifier.Setting()`.
  Уведомления включены по умолчанию. Реальный показ тоста требует ручной проверки.
- **Тесты.** Unit-тесты в `services/notifications.rs` и интеграционные
  `notifications_only_for_new_inbox_mail_after_initial_sync`,
  `notification_failure_does_not_break_sync`, `notifications_are_independent_per_account`
  в `crates/rustmail-core/tests/sync.rs`.

## 15. Ошибки, логи, наблюдаемость

- `thiserror` на границах слоёв: `DomainError`, `PortError` (`Disconnected`, `Auth`, `Protocol`,
  `RateLimited{retry_after}`, `NotFound`, `Storage`), `AppError` (с `user_message()` для UI).
- В IPC отдаётся `{ code, message, retryable }`; стектрейсы и внутренние детали — только в лог.
- `tracing` с фильтром по модулю (`rustmail_core::adapters::imap=debug`, прочее `info`),
  файл `%APPDATA%/RustMail/logs/rustmail.YYYY-MM-DD.log`, ротация по дням, хранение 7 файлов.
- **Редакция полей**: собственный `Debug`-impl у `Credentials`, `OAuthTokens`; тела писем,
  заголовки авторизации, `code`/`refresh_token` в лог не попадают никогда — это проверяется
  тестом, который перехватывает `tracing`-события и падает при совпадении с секретом.
- Счётчики синхронизации (писем/сек, длительность FETCH, число реконнектов) — в структурированном
  виде, чтобы была возможность ответить на «почему медленно» без отладчика.

---

## 16. Основные сценарии

**Добавление IMAP-аккаунта**

```
UI → invoke("account_add", config)
   → validate(config)                     (домен)
   → SecretStore::set(secret_ref, pass)   (Credential Manager)
   → ImapConnectionActor::connect + LIST  (проверка до сохранения)
   → INSERT accounts + mailboxes (роли по special-use)
   → spawn AccountSupervisor (sync + idle)
   → emit account:ready
```

**Приход письма (IMAP)**

```
IdleWatcher → RealtimeEvent::NewMail(inbox)
   → SyncEngine::sync_scope(Mailbox(inbox), priority=high)
   → actor: UID FETCH <uid_next>:* (ENVELOPE BODYSTRUCTURE FLAGS)
   → ChangeSet { scope: Mailbox, next_cursor: {uid_validity, uid_next}, changes }
   → транзакция: INSERT писем + блобов + FTS + mailboxes.uid_next
   → emit mail:changed { mailbox_ids: [inbox], added, updated }
   → Notification: "Новое письмо от …"   (только для Inbox и при включённых уведомлениях)
```

**Инкремент Gmail (одна запись для всего ящика)**

```
таймер (60/300 с) или ручное «Обновить»
   → SyncEngine::sync_scope(Account)
   → history.list(startHistoryId = accounts.gmail_history_id, maxResults=500)
   → on 404: SyncCursorExpired → полный ресинк → getProfile → новый historyId
   → для каждой записи: messagesAdded → upsert; labelsAdded/Removed → дельта в message_labels;
                        messagesDeleted → DELETE; незнакомое письмо → fetch_meta
   → транзакция: изменения + accounts.gmail_history_id (из ответа) на каждую страницу
   → emit mail:changed { mailbox_ids: затронутые метки (из применённых дельт) }
```

**Открытие письма**

```
UI → invoke("message_get", id)
   → БД: метаданные + message_bodies
   → если html_safe IS NULL: actor FETCH BODY[] (или blobstore hit) → parse → sanitize → save
   → ответ: { headers, html_safe(sanitized), attachments[], has_remote_content }
```

**Поиск**

```
UI → invoke("search", {query, account?, folder?, limit})
   → search::build_fts_query(query)     (экранирование, prefix)
   → SELECT … JOIN messages … ORDER BY bm25(messages_fts)
   → сниппеты через snippet(messages_fts, 3, '<b>', '</b>', '…', 32)
```

**Отправка, оборвавшаяся после DATA**

```
outbox.worker: MAIL FROM → RCPT TO → DATA(354)
   → attempt.phase='body_sent'                     (журнал намерения, до записи тела)
   → message_iter([body, &[]])                      точка записана, ответа нет
   → таймаут/обрыв  → outbox.state='uncertain', attempt.result='uncertain', uncertain_since
   → автопроверка ровно один раз, через 60 с (серверу надо успеть сохранить копию):
        Gmail  → messages.list(q="rfc822msgid:<id>")
        IMAP   → UID SEARCH HEADER Message-ID "<id>" в Sent (если сервер сохраняет копию)
   → найдено    → probe_state='found', state='sent', confirmed_by='server_copy', sent_copy=2
   → не найдено → probe_state='not_found', state остаётся 'uncertain'  (не доказательство неотправки)
   → нельзя     → probe_state='unavailable', state остаётся 'uncertain'
   → UI: «Не удалось подтвердить отправку» + «Проверить наличие копии» / «Подтвердить отправку» /
         «Повторить отправку» (предупреждение о дубле) / «Оставить как есть»   (§14.7)
   → повтор: тот же raw_sha256, тот же Message-ID, новая строка
             outbox_attempts(trigger='user_retry') в одной транзакции с → 'sending'
   → «Подтвердить отправку» → state='sent', confirmed_by='user' (отдельно от server_copy)
```

**Старт после аварийного завершения**

```
app::setup → maintenance::recover()
   → tmp/*.part старше 1 ч → удалить
   → outbox WHERE state='sending':
        phase до 'body_sent'        → 'queued'    (безопасный повтор)
        'body_sent' без result      → 'uncertain' (автопроверка через 60 с)
        'body_sent', result=accepted → 'sent'     (дописать sent_copy идемпотентно)
        'sending' без строки в outbox_attempts → 'queued' (попытка не начиналась)
   (записи, уже находящиеся в 'uncertain', не меняются — ни по возрасту, ни по числу попыток)
   → blobs: сверка size у блобов, открытых вчера; выборочный хэш
   → GC блобов-сирот старше 24 ч
   → затем AccountSupervisor'ы и outbox.worker
```

---

## 17. Риски

| Риск | Вероятность | Влияние | Митигация |
|------|-------------|---------|-----------|
| `async-imap` содержит дефект в нужной нам части (IDLE/XLIST/QRESYNC) | средняя | высокое | фасад-актор, интеграционные тесты против публичных серверов + локального `dovecot` в Docker (dev-контур), путь замены на `imap-next` |
| Gmail API: квоты и «history expired» в реальных аккаунтах | высокая | среднее | ретраи с backoff, полный ресинк по 404, лимитер под 250 units/сек; `messages.get` пачками нельзя — `batch`-эндпоинт Gmail закрыт в 2023, поэтому первичный синк 5 000 писем ≈ 100 с на пределе квоты |
| Gmail: `historyId` протухает, пока приложение закрыто (валиден от недели до часов) | средняя | среднее | превентивный полный ресинк при `gmail_history_synced_at` старше 6 суток; 404 → ресинк; курсор пишется только вместе с данными (§7.3) |
| Дубль письма после неопределённого результата SMTP | средняя | высокое | состояние `uncertain`, автоповтора нет (ни по таймеру, ни при старте), повтор только по явной кнопке с предупреждением, проверка по `Message-ID` в Sent/`rfc822msgid`; одинаковый `Message-ID` **не** гарантирует дедупликацию у получателя (§14.3) |
| Пользователь повторяет отправку и получатель видит два письма с одним `Message-ID` | средняя | среднее | предупреждение в кнопке дословно называет риск; в истории сохранены обе попытки и `trigger='user_retry'`; собственного «отправить как новое» нет намеренно — это скрыло бы факт дубля (§14.3, §14.7) |
| Проверка результата отправки невозможна (IMAP-сервер не сохраняет копию в Sent) | высокая для части провайдеров | среднее | `probe_state='unavailable'`, UI честно показывает «проверка недоступна»; «не найдено» никогда не даёт `failed`; решение за человеком (§14.3, §14.7) |
| Перехват ссылок в iframe не подтверждён на реальном WebView2 | средняя | среднее | спайк первым делом на Этапе 2 с 6 критериями приёмки; план B — панель «Ссылки в письме», не зависящая от WebView2 (§12, п. 3) |
| GC удалит блоб живого письма (гонка с записью) | низкая | высокое | окно 24 ч по `orphan_since`, `ON DELETE RESTRICT`, GC только по таблице, а не по каталогу (§10.5) |
| Блобы, БД и FTS не шифрованы | принято осознанно | высокое при утере устройства/профиля | модель угроз §13.4; путь шифрования заложен через `BlobStore`/`KeyProvider` без изменения схемы |
| Верификация Google для restricted scope `mail.google.com` не пройдена | высокая | блокирует продуктив Gmail | в Testing refresh-токен живёт 7 дней → недельный цикл входа; заявка на верификацию — организационная задача (§13.3) |
| Outlook требует регистрации приложения в Entra ID | высокая | блокирует сценарий | заранее решить: свой client_id (требуется регистрация) или ограничиться паролем приложения (Microsoft его тоже отключил) — **вопрос к вам, §18** |
| Mail.ru/Яндекс требуют «пароль приложения» и включённый IMAP | высокая | низкое | понятная ошибка + инструкция в UI со ссылкой на страницу настроек провайдера |
| Русский поиск без стемминга даёт пропуски | средняя | низкое | префиксный поиск; опциональный trigram-индекс |
| Большой ящик (100k+ писем) при первом запуске | средняя | среднее | приоритетная синхронизация последних 500, остальное фоново, лимит одновременных FETCH, индикатор прогресса |
| Блокировки OAuth-провайдерами встраиваемого webview | высокая | среднее | системный браузер + loopback (уже в решении) |
| Утечка секрета в лог | низкая | критичное | редакция в типах + тест на перехват логов |
| Tauri-обновление ломает capability-модель | низкая | среднее | фиксация версий, `capabilities/default.json` минимален (только opener/dialog/notification) |

---

## 18. Отклонения от ТЗ и открытые вопросы

**Отклонения (требуют вашего согласия):**

1. Svelte **без SvelteKit** (в ТЗ — «Svelte», итог — SPA + Vite).
2. Gmail: чтение — REST API, отправка — SMTP (`ТЗ` допускает «SMTP для отправки»; запрещаю
   Gmail-IMAP и Gmail `messages.send`, чтобы не было двух путей).
3. Отказ от крейта `imap` (ТЗ называет «IMAP Client») в пользу `async-imap`.
4. Таблица `message_labels` вместо поля «папка» у письма.
5. Тела писем — **единое** content-addressed хранилище на профиль (§10), в SQLite только учёт
   (`blobs`, `messages.blob_sha256`); вложения не материализуются, извлекаются по требованию.
6. Поиск — FTS5.
7. OAuth — на крейте `oauth2` 5.0.0, свой код только для loopback-слушателя и хранения токена
   (изменено против 0.1, где был свой PKCE-модуль).
8. Порядок этапов ТЗ сохраняется; внутри Этапа 6 добавляется `outbox` (он же «отложенная отправка»).
9. Курсор синхронизации разнесён по областям: `accounts.gmail_history_id` (аккаунт) и
   `mailboxes.uid_validity/uid_next/modseq` (папка) — вместо JSON-колонки `mailboxes.sync_cursor`.
10. Перехват ссылок из письма — в родительском документе (`click` на `contentDocument`), а не
    схемой `rustmail-link://`. Причина: на Windows `wry` подписан только на `NavigationStarting`,
    кастомные схемы в WebView2 не поддерживаются нативно. Требует спайка (§12, п. 3, §19).
11. `outbox` получает состояние `uncertain`: отправка с неизвестным результатом не повторяется
    автоматически, а проверяется по `Message-ID` и решается пользователем (§14.3). Уточнено
    по вашим решениям: автопроверка через 60 с остаётся, но её `not_found` никогда не даёт
    `failed`; «Подтвердить отправку» — отдельный от серверного подтверждения факт
    (`confirmed_by='user'`); повтор идёт с исходным `Message-ID` и сохранённым MIME; записи
    `uncertain` и их блобы хранятся бессрочно.
12. Принцип минимальных scope: Gmail — один рабочий scope (`mail.google.com`) плюс `openid email`
    для показа адреса; Microsoft 365 — два (`IMAP.AccessAsUser.All`, `SMTP.Send`) плюс
    `offline_access`/`openid profile email`. Ничего «на будущее» не запрашивается.

**Вопросы, на которые нужен ваш ответ (можно после Этапа 1, но лучше сейчас):**

1. **Outlook/Microsoft 365.** Для OAuth нужен зарегистрированный client_id приложения в Entra ID
   (бесплатно, но требует вашей учётной записи). Варианты: (а) вы регистрируете приложение и даёте
   client_id; (б) Outlook поддерживается только через пароль приложения, если тенант его разрешает
   (у большинства уже нет); (в) Outlook выносится на Этап 9 как «экспериментально». Мой выбор по
   умолчанию — (а), в Этапе 4 закладывается конфиг `client_id` из файла настроек, а не из кода.
2. **Gmail OAuth:** client_id типа «Desktop app» тоже регистрируете вы; в Этапе 7 без него нельзя
   протестировать end-to-end. Пока его нет, Gmail-адаптер собирается и проверяется на моках +
   локальном фейковом сервере. Если Gmail не приоритет — сдвигаем Этап 7 на конец.
3. **Уведомления.** Нужны тосты Windows только для INBOX или для всех папок, помеченных
   «уведомлять»? По умолчанию: INBOX всегда, остальные — по флагу папки.
4. **Шифрование локальной БД — вопрос закрыт вами (не делаем).** Решение осталось прежним, но
   теперь зафиксировано вместе с моделью угроз: §13.4 перечисляет, от кого это защищает (вынос
   диска, копия профиля, снапшот) и от кого нет (вредонос в сессии пользователя). Путь
   добавления позже заложен в четырёх ограничениях, см. §13.4. Открытым остаётся только выбор
   ключа на будущее: DPAPI+TPM (закрывает L1/L3/L4) или мастер-пароль (единственный вариант,
   закрывающий L2). Можно решать на Этапе 9 — сейчас это ничего не блокирует.
5. **Gmail: верификация приложения.** `https://mail.google.com/` — restricted scope. Пока
   приложение в статусе `Testing`, refresh-токен живёт 7 дней, то есть пользователь входит заново
   каждую неделю. Варианты: (а) проходим верификацию Google позже (нужны публичная политика
   конфиденциальности и домен); (б) остаёмся в `Testing` — годится для личного использования;
   (в) Gmail переносится в конец плана. По умолчанию принято (б) для разработки и (а) до релиза.
6. **Политика для `uncertain` — вопрос закрыт вами.** Решено: автоповтора нет ни по таймеру, ни
   при старте; автопроверка через 60 с — только дополнительная попытка найти копию, и её
   `not_found` ничего не доказывает; повтор отправки — только по кнопке с предупреждением о
   дубле; повтор использует исходные `Message-ID` и MIME; записи `uncertain` и их блобы живут
   бессрочно, пока человек сам не решит их судьбу (§14.3, §14.7, §10.5). Отдельной функции
   «отправить как новое письмо» нет — по вашему решению.
7. **Резервное копирование/экспорт.** Не входит в ТЗ. Упоминаю как кандидата на Этап 9:
   экспорт `.eml`/mbox выбранных писем и «восстановить из бэкапа».
8. **Локализация интерфейса.** Сейчас русский UI? ТЗ не задаёт. Предлагаю: строки сразу в
   `strings.ts` с ключами, чтобы второй язык добавлялся без переписывания компонентов.

---

## 19. Уточнения к плану этапов

| Этап | Объём (уточнён) | Критерий готовности |
|------|-----------------|---------------------|
| 0 | этот документ | согласие на отклонения §18 |
| 1 | воркспейс, `rustmail-core` + `rustmail-app`, Vite+Svelte, окно с пустым каркасом, `tracing`, конфиг, CI-скрипт `cargo fmt --check && cargo clippy -D warnings && cargo test`, `npm run check` | приложение запускается, собирается `cargo build` и `npm run build`, миграций ещё нет |
| 2 | **первым делом спайк перехвата ссылок (§12, п. 3)**, затем экраны: папки, список, просмотр (iframe), формы настроек; без БД — на ин-мемори данных | спайк: 6 критериев приёмки из §12, п. 3 пройдены на Windows 10 и 11; если нет — включается план B (панель «Ссылки в письме»); UI кликается, проверен в 390 и 1280 px |
| 3 | миграции, репозитории, FTS, `BlobStore` (единое хранилище + GC + восстановление), тесты схемы | CRUD-тесты на временной БД; FTS-запросы работают; тесты: «сирота не удаляется до 24 ч и удаляется после», «авария между файлом и строкой не даёт битого письма», `PRAGMA integrity_check` на сгенерированной БД |
| 4 | IMAP: подключение, LIST, проверка кредов, добавление/удаление аккаунта | реальный аккаунт добавляется, папки видны; смена `UIDVALIDITY` → полный ресинк папки |
| 5 | приём: FETCH, парсинг, вложения, просмотр, счётчики | в INBOX видны письма, тело и вложения открываются; повторная загрузка того же письма не создаёт второй файл (дедупликация) |
| 6 | отправка: MIME, SMTP, XOAUTH2, outbox с фазами и `uncertain`, восстановление после перезапуска, ответ/пересылка | письмо доходит до получателя, копия в Sent; на фейковом SMTP: обрыв после точки → `uncertain` и **нет** автоповтора; «убитый» процесс на каждой фазе → восстановление приводит к ожидаемому состоянию без дубля |
| 7 | Gmail REST + OAuth (крейт `oauth2`, loopback) | Gmail-аккаунт синхронизируется и отправляет; тесты: `labelsRemoved=[INBOX]` не удаляет письмо; `messagesDeleted` удаляет; 404 на `startHistoryId` → полный ресинк; `state` не совпал → отказ |
| 8 | IDLE, фоновая синхронизация, восстановление после сна/сети | новое письмо появляется без ручного «Обновить» за < 10 с |
| 9 | полировка, уведомления, настройки, упаковка MSI/NSIS, квота кэша | установщик ставится на чистую Windows 10/11 |

---

## 20. Источники

Версии и состояние пакетов (проверено 14.12.2026):

- crates.io API: https://crates.io/api/v1/crates/async-imap, /tauri, /sqlx, /imap, /mail-parser, /lettre, /keyring, /ammonia
- `async-imap` репозиторий: https://github.com/async-email/async-imap (релиз 0.12.0 от 30.09.2026)
- `Session::idle()` в документации: https://docs.rs/async-imap/0.12.0/async_imap/struct.Session.html
- `imap` (jonhoo) — последний стабильный 2.4.1 от 08.02.2025: https://github.com/jonhoo/rust-imap
- `imap-codec` / `imap-next` (sans-IO альтернатива): https://github.com/duesee/imap-codec
- FTS5 в bundled SQLite (`-DSQLITE_ENABLE_FTS5`): https://github.com/rusqlite/rusqlite/blob/master/libsqlite3-sys/build.rs
- `sqlx-sqlite` зависимость `libsqlite3-sys/bundled`: https://github.com/launchbadge/sqlx/blob/main/sqlx-sqlite/Cargo.toml
- npm registry: svelte 5.61.0, vite 8.4.2, typescript 7.0.2, @tauri-apps/api 2.13.0

Проверено отдельно для версии 0.2 (14.12.2026):

- `oauth2` 5.0.0, опубликован 21.01.2025 — https://crates.io/api/v1/crates/oauth2;
  активность репозитория (коммиты 21–22.02.2026, подготовка 6.0) —
  https://api.github.com/repos/ramosbugs/oauth2-rs/commits
- `lettre`: публичный API SMTP-соединения, на котором построен журнал фаз (`command`,
  `message_iter`, `read_response`) — https://github.com/lettre/lettre/blob/master/src/transport/smtp/client/connection.rs
- `wry` (Windows/WebView2): подписка только на `NavigationStarting`, `FrameNavigationStarting`
  не регистрируется; кастомные схемы эмулируются переписыванием в `http(s)://` с перехватом
  `WebResourceRequested` — https://github.com/tauri-apps/wry/blob/dev/src/webview2/mod.rs
  (обоснование ограничения WebView2 — https://github.com/MicrosoftEdge/WebView2Feedback/issues/73)
- Gmail `users.history.list`: обязательный `startHistoryId`, ответ 404 для устаревшего курсора,
  срок жизни `historyId` «как минимум неделя, иногда часы», записи `messagesAdded`,
  `messagesDeleted`, `labelsAdded`, `labelsRemoved` —
  https://developers.google.com/gmail/api/reference/rest/v1/users.history/list
- Gmail IMAP/SMTP через XOAUTH2 и требование scope `https://mail.google.com/` —
  https://developers.google.com/workspace/gmail/imap/xoauth2-protocol
- Microsoft 365: OAuth для IMAP/SMTP, разрешения `IMAP.AccessAsUser.All` и `SMTP.Send`,
  `offline_access` — https://learn.microsoft.com/en-us/exchange/client-developer/legacy-protocols/how-to-authenticate-an-imap-pop-smtp-application-by-using-oauth
