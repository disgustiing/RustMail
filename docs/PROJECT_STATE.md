# RustMail — паспорт проекта (handoff)

Версия: 0.47 · Дата: 19.12.2026 · Обновляется по завершении каждого этапа.

Что изменилось в 0.47 (диагностическое тестовое системное уведомление Windows):

- `crates/rustmail-app/src/notifications.rs` — механизм Toast вынесен в общий
  `win::show_toast_text(app_id, title, body)` (тот же путь: COM MTA, ярлык с AUMID,
  XmlDocument, `CreateToastNotifierWithId`, `Show`; реальные уведомления вызывают его
  через `show_toast`). Добавлены `TEST_NOTIFICATION_TITLE`/`TEST_NOTIFICATION_BODY`,
  `send_test_notification_with` (логи `app_id`, `api_result`, ошибки без персональных
  данных). Настройки, почта, счётчики не читаются и не меняются.
- `crates/rustmail-app/src/commands/settings.rs` — IPC-команда `send_test_notification`
  (зарегистрирована в `lib.rs`) и `send_test_notification_via`; ошибка Windows API
  возвращается как `{ code: "notification_error", message }`.
  Тесты (4): вызов механизма с точными текстами, проброс ошибки API, успешный маппинг,
  неизменность аккаунтов и настроек в реальной временной SQLite после тестового вызова.
- `src/lib/testNotification.ts` — чистое состояние кнопки (`idle/sending/ok/error`) и
  защита от повторного нажатия (`canSendTestNotification`, `runTestNotification`).
- `src/lib/api.ts` — `sendTestNotification()` → invoke `send_test_notification`.
- `src/lib/components/AccountManager.svelte` — в секции «Приватность», ряд
  «Уведомления о новых письмах», кнопка «Отправить тестовое уведомление»,
  блокировка на время запроса, статус «Запрос на уведомление отправлен Windows.»
  (не «показано») или понятная ошибка.
- `src/lib/i18n.ts` — ключи `privacy.notifyTest*` (единственный существующий язык — ru).
- `tests/testNotification.test.ts` — 5 node-тестов: успех, ошибка, защита от повторного
  нажатия, кнопка вызывает только `send_test_notification`, тексты локализации.
- Проверки 0.47 (19.12.2026): `cargo fmt --all -- --check`,
  `cargo check --workspace --offline --locked`,
  `cargo clippy --workspace --all-targets --offline --locked -- -D warnings`,
  `cargo test --workspace --offline --locked`, `npm run check`, `npm run build`,
  node-тесты (137 passed, 0 failed) — все зелёные. Реальный показ тоста Windows
  проверен пользователем вручную 20.12.2026 — уведомления отображаются.

UI-полировка (без повышения версии, 19.12.2026): компоновка окна «Аккаунты», секция
«Приватность» в `AccountManager.svelte`. Три высокие карточки заменены тремя компактными
горизонтальными рядами (`.privacy-rows` / `.privacy-row-item`): слева название и пояснения,
справа переключатель или выбор режима; в ряду уведомлений справа также кнопка тестового
уведомления, подсказка и статус. На ширине ≤680px ряд перестраивается в одну колонку.
Тексты, ключи i18n, настройки, IPC, backend и поведение One-Click/изображений/уведомлений
не менялись. Проверки: `npm run check`, `npm run build`, node-тесты (137 passed, 0 failed);
визуальная проверка в браузере/WebView2 не выполнялась.

Прокрутка окна «Аккаунты» (без повышения версии, 20.12.2026): в
`src/lib/components/AccountManager.svelte` под закреплённым `.head` добавлен общий
контейнер `.content` (`flex: 1 1 auto; min-height: 0; overflow-y: auto`), внутрь
которого перенесены сообщение `.feedback`, секция «Приватность» и `.body` с двумя
колонками. У `.body` убрана собственная прокрутка (`overflow: auto`); у `.head`
добавлен `flex: none`. Теперь заголовок и кнопка «Закрыть» неподвижны, а всё
остальное содержимое (приватность, аккаунты, форма добавления IMAP) прокручивается
одной полосой; горизонтальная раскладка колонок и адаптив ≤720px сохранены.
Функциональность, IPC, backend и настройки не менялись. Ручная проверка
пользователем в Windows (20.12.2026): прокрутка окна и закреплённый заголовок
работают корректно.

Подготовка Git (без повышения версии, 19.12.2026): `.gitignore` дополнен правилами
для локальных БД (`*.db`, `*.sqlite*`), логов (`*.log`), временных файлов
(`*.tmp`, `*.swp`, `*~`, `.DS_Store`); создан первый коммит с исходниками,
миграциями, тестами, конфигурацией и документацией (без `target/`, `node_modules/`,
`dist/` и локальных данных).

Что изменилось в 0.46 (исправление автопоказа письма при запуске):

- Причина: `loadMessages` в `src/App.svelte` при отсутствии сохранённого выбора
  (`keepId === null` или письмо исчезло после сортировки/фильтра/синхронизации)
  сам подставлял первое письмо списка (`loaded[0]?.id`), из-за чего при запуске
  и смене папки автоматически открывалось письмо и отмечалось прочитанным;
  то же делал `openNewsletter`.
- `src/lib/mailSelection.ts` — новая чистая функция `selectionAfterListLoad`:
  выбор сохраняется только если это явно выбранное письмо, которое ещё есть в
  списке; иначе `null` (письмо не выбрано).
- `src/App.svelte` — `loadMessages` использует `selectionAfterListLoad` вместо
  автоподстановки первого письма; `openNewsletter` сбрасывает `selectedId` в
  `null` и больше не выбирает первое письмо. Ручной выбор кликом, сохранение
  выбора при сортировке/фильтре/синхронизации не изменились. Синхронизация,
  IDLE, уведомления и счётчики непрочитанных не затронуты.
- Тесты: новый `tests/mailSelection.test.ts` (6 тестов: нет автовыбора при
  начальной загрузке и смене папки, сохранение явного выбора, исчезнувшее
  письмо не заменяется первым, ручной клик открывает письмо, пустой список).
- Проверки 0.46 (19.12.2026): `cargo fmt --all -- --check`,
  `cargo check --workspace --offline --locked`,
  `cargo clippy --workspace --all-targets --offline --locked -- -D warnings`,
  `cargo test --workspace --offline --locked` (все пакеты passed, 0 failed),
  `npm run check` (0 ошибок/0 предупреждений), `npm run build`,
  node-тесты (132 passed, 0 failed).
  Визуальная проверка в запущенном приложении Windows не выполнялась.

Что изменилось в 0.45 (исправление этапа 8.3 — доставка системных уведомлений Windows):

- Причина: WinRT-тост отправлялся с AUMID `app.rustmail.desktop`, не зарегистрированным
  в Windows ярлыком меню «Пуск» (для обычного Win32-процесса Windows 10/11 подавляет такой
  тост), а COM на потоке показа (`spawn_blocking`) не инициализировался
  (`CO_E_NOTINITIALIZED`); ошибки уходили только в `tracing::warn!`.
- `crates/rustmail-app/src/notifications.rs` — перед показом создаётся/обновляется ярлык
  `%APPDATA%\Microsoft\Windows\Start Menu\Programs\RustMail.lnk` с `PKEY_AppUserModel_ID`
  = идентификатор Tauri (`IShellLinkW` + `IPropertyStore` + `SHChangeNotify`), вызывается
  `CoInitializeEx(MTA)`/`CoUninitialize`, логируется `ToastNotifier.Setting()`
  (`enabled`/`disabled_for_application`/`disabled_for_user`/…), вызов и результат
  `ToastNotification.Show`. Успешный HRESULT не считается доказательством показа.
- Диагностические логи без содержимого писем: обнаружение новых писем (core `sync.rs`),
  фильтр (прочитанные/старые/повторы), принятие к отправке, вызов Windows API, результат и
  ошибка (`notifications.rs`).
- `crates/rustmail-app/Cargo.toml` — у крейта `windows` 0.62.2 добавлены фичи Win32
  (`Win32_UI_Shell`, `Win32_System_Com`, `Win32_Storage_EnhancedStorage` и др.); версия
  крейта и `Cargo.lock` не менялись.
- Тесты: добавлен `notifications_are_independent_per_account` в `crates/rustmail-core/tests/sync.rs`
  (два аккаунта, независимые уведомления, без дублей при повторной синхронизации).
- Проверки 0.45 (19.12.2026): `cargo fmt --all -- --check`, `cargo check --workspace
  --offline --locked`, `cargo clippy --workspace --all-targets --offline --locked -- -D warnings`,
  `cargo test --workspace --offline --locked` (298 passed, 0 failed), `npm run check`
  (0 ошибок/0 предупреждений), `npm run build`, node-тесты (126 passed, 0 failed).
  Реальный показ тоста в Windows 10/11 не проверен — требуется ручная проверка.

Что изменилось в 0.44 (Этап 8.3 — системные уведомления Windows о новых письмах):

- `crates/rustmail-core/src/services/notifications.rs` — новый модуль, независимый от Tauri:
  `NewMailCandidate` (uid, seen, sent_at), `select_notifiable_keys` (уведомляют только
  непрочитанные письма «Входящих» из инкрементальной синхронизации с датой не старше
  24 часов), `NotificationGate` (ограниченный набор 1024 ключей
  `account:mailbox:uidvalidity:uid` — дедупликация при пересечении фоновой синхронизации
  и IDLE), `NewMailEvent` (account_id, account_email, new_count — тема, отправитель и текст
  письма не раскрываются), трейт `NewMailSink` и `NewMailNotifier` (ошибка показа
  логируется и не влияет на синхронизацию).
- `crates/rustmail-core/src/services/sync.rs` — `SyncSummary` получил `new_inbox_keys`
  (serde skip, в IPC не передаются); `SyncService::with_notifications`; публичный
  `sync_account_notifying` (уведомляет) — его вызывают фоновый менеджер
  (`background_sync.rs`) и IDLE-триггер; ручной `sync_account` уведомлений не отправляет.
  Первичная загрузка (`last_uid = None`) и смена UIDVALIDITY не уведомляют.
- `crates/rustmail-app/src/notifications.rs` — реализация `NewMailSink`: настройка
  `notify_new_mail` (таблица `settings`, ключ `notifications.new_mail`, по умолчанию
  включено) читается в фоновой задаче; тост Windows — нативный WinRT
  `ToastNotificationManager` через крейт `windows` 0.62 (уже в Cargo.lock как зависимость
  Tauri; новые транзитивные крейты не добавлялись). Показ выполняется
  `tauri::async_runtime::spawn` + `spawn_blocking` — синхронизация не блокируется.
  Ошибка тоста/настроек — только `tracing::warn!`.
- Настройка `notify_new_mail` добавлена в `AppSettings` (core и TS), панель «Приватность»
  в `AccountManager.svelte` (переключатель с пояснением приватности), i18n-ключи
  `privacy.notify*`.
- Тесты: unit-тесты в `notifications.rs` (первичная синхронизация, свежесть/прочтение,
  дедупликация, несколько аккаунтов, ошибка sink) и интеграционные в
  `tests/sync.rs` (`notifications_only_for_new_inbox_mail_after_initial_sync`,
  `notification_failure_does_not_break_sync`).
- Проверки 0.44 выполнены (19.12.2026): `cargo fmt --all -- --check`, `cargo check --workspace
  --offline`, `cargo clippy --workspace --all-targets --offline -- -D warnings`,
  `cargo test --workspace --offline` (297 passed, 0 failed), `npm run check` (0 ошибок/0
  предупреждений), `npm run build`, node-тесты (126 passed, 0 failed). Поправлены тестовые
  фикстуры: `SyncSummary` в `tests/sync.rs` получил поле `new_inbox_keys`, а блокировка
  `sink.events` вынесена в область видимости перед `.await` (clippy `await_holding_lock`).

Что изменилось в 0.43 (исправление счётчика непрочитанных после IDLE):

- Причина: `ExecutorSyncTrigger::run_sync` (`crates/rustmail-core/src/services/idle_watcher.rs`)
  вызывал `BackgroundSyncExecutor::run_account_sync` напрямую и не вызывал notifier,
  поэтому после IDLE-синхронизации событие Tauri `account-synced` не отправлялось.
  Список писем обновлялся отдельными командами, а sidebar (счётчики `unreadCount` из
  `listAccounts`) оставался со старым значением до ручного обновления.
- Исправлено минимально: `ExecutorSyncTrigger` получил поле `notifier: Option<SyncNotifier>`;
  после успешной синхронизации при наличии изменений (`summary_has_changes`, не все папки
  упали) вызывается тот же notifier, что у `BackgroundSyncManager`. `setup.rs` передаёт
  клон notifier в оба механизма. Протокол IDLE, периодическая синхронизация, сохранение
  писем, БД и запросы не менялись.
- Frontend: обработчик события вынесен в `src/lib/accountSynced.ts` (`handleAccountSynced`);
  `App.svelte` вызывает его в подписке `onAccountSynced` (поведение прежнее:
  `reloadAccounts(true)` для активного аккаунта, перечитывание черновиков в папке
  «Черновики»).
- Тесты: `crates/rustmail-core/tests/sync.rs::idle_sync_notifies_and_sidebar_gets_new_inbox_unread_count`
  (IDLE-триггер с одним новым непрочитанным письмом вызывает notifier, `unread_count`
  Inbox = 1); `tests/accountSynced.test.ts` (обработчик `account-synced` перечитывает
  аккаунты и sidebar получает `unreadCount` Inbox 0 → 1; чужой аккаунт и destroyed
  игнорируются; черновики и ошибки).
- Проверено тестами; вручную в Windows 10 после исправления не проверялось.

Что изменилось в 0.42 (Этап 8.2 — IMAP IDLE):

- `crates/rustmail-core/src/adapters/imap/proto.rs` — в собственный IMAP-клиент
  (async-imap в проекте не используется) добавлены `idle_begin` (`<tag> IDLE`,
  ожидание `+ idling`), `idle_poll` (`IdleEvent::{Changed, Other, ServerEnded, Timeout}`),
  `idle_done` (`DONE` + ожидание отмеченного ответа), `capabilities_support_idle`
  (регистронезависимая проверка `IDLE` в `CAPABILITY`). Изменениями папки считаются
  `* N EXISTS|RECENT|EXPUNGE|FETCH`; `* OK Still here` — не уведомление; `* BYE` —
  обрыв соединения. Таймаут чтения сокета в IDLE (`WouldBlock`/`TimedOut`) —
  штатное ожидание, а не ошибка.
- `crates/rustmail-core/src/ports/imap.rs` — порт `ImapIdle` (`idle_cycle`),
  `IdleWatchRequest` (endpoint, credentials, папка, `max_idle`, `poll_timeout`,
  `cancel: Arc<AtomicBool>`) и `IdleCycleOutcome::{Finished{notified}, Unsupported}`.
- `crates/rustmail-core/src/adapters/imap/mod.rs` — `ImapClient::idle_cycle` в
  `spawn_blocking`: LOGIN → CAPABILITY → нет `IDLE` ⇒ `Unsupported` → SELECT INBOX →
  таймаут чтения `poll_timeout` → IDLE до уведомления/`max_idle`/отмены → DONE →
  LOGOUT. Письма IDLE не получает и не сохраняет.
- `crates/rustmail-core/src/services/idle_watcher.rs` — `IdleWatcher`: один
  экземпляр на приложение (`try_start`), тик 30 с сверяет включённые аккаунты и
  держит не более одной последовательной задачи на аккаунт (только INBOX).
  Уведомление → `ExecutorSyncTrigger` берёт тот же `SyncCoordinator`
  (`SyncSource::Background`), ждёт освобождения до 5 мин (шаг 2 с) и один раз
  вызывает `BackgroundSyncExecutor::run_account_sync`; после — снова IDLE.
  Сервер без IDLE → аккаунт помечается `dormant`, лог `fallback to periodic sync`,
  повторных попыток нет; периодическая синхронизация этапа 8.1 не менялась.
  Ошибки/обрыв → экспоненциальный backoff 5 с → … → 10 мин (`retry_delay`),
  после паузы ≥ 120 с (сон Windows) счётчик сбрасывается. `stop_account(id)`
  (удаление аккаунта в `commands/accounts.rs`) и исчезновение аккаунта из
  включённых останавливают задачу через флаг `cancel`. `request_shutdown()` —
  закрытие приложения (`lib.rs`, `RunEvent::Exit`). `max_idle` 25 мин < 29 мин
  RFC 2177. Логи: `IDLE started/finished`, `IDLE notification received`,
  `reconnect scheduled`, `fallback to periodic sync`, `error_kind`, обезличенный
  аккаунт; без паролей и содержимого писем.
- `crates/rustmail-app/src/setup.rs` — `SqliteIdleAccountSource` (SQLite-аккаунты
  `is_enabled`, `SecretStore`, роль `inbox`), `StorageState.idle_watcher`, запуск
  `run()` через `tauri::async_runtime::spawn`.
- Тесты: юнит-тесты `proto.rs` (IDLE-команды, CAPABILITY, классификация строк) и
  11 тестов `idle_watcher_tests` в `crates/rustmail-core/tests/sync.rs` на
  мок-транспорте с реальным `SyncCoordinator` и `BackgroundSyncManager`.
- Не проверено на реальном Mail.ru: работа IDLE в Windows-приложении (ожидает
  ручной проверки).

Что изменилось в 0.41 (Этап 8.1 — фундамент фоновой синхронизации):

- `crates/rustmail-core/src/services/sync_coordinator.rs` — `SyncCoordinator` /
  `SyncPermit` / `SyncSource` (`Manual` | `Background`): одна эксклюзивная блокировка
  для ручных IPC-команд, фонового менеджера и фонового обновления после отправки.
  Пропуск освобождается в `Drop` (в том числе при отмене будущего). Заменила бывший
  `AtomicBool sync_lock` в `StorageState`.
- `crates/rustmail-core/src/services/background_sync.rs` — `BackgroundSyncManager`
  (без зависимости от Tauri). Трейты `SyncAccountDirectory` (реализован для
  `AccountRepo`: только `is_enabled`, интервал из `accounts.sync_interval_s` или
  15 мин по умолчанию, границы 60 с … 6 ч) и `BackgroundSyncExecutor` (реализован для
  `SyncService::sync_account` — существующий инкрементальный путь, курсоры не тронуты).
  Цикл: тик 15 с → опрос списка аккаунтов (добавление/удаление/отключение подхватываются
  автоматически) → последовательная синхронизация не более одного аккаунта за раз.
  Таймаут аккаунта 10 мин; временные ошибки (`Connection`, `Tls`, `Protocol`,
  `Database`, `Storage`, `BlobCorrupted`, `Integrity`, таймаут, «все папки упали»)
  повторяются с экспоненциальной паузой 1 → 2 → … → 30 мин; постоянные (`Authentication`,
  `Secret`, `Invalid` и др.) — сразу пауза 30 мин; `NotFound` убирает аккаунт из
  расписания. `request_shutdown()` отменяет текущую синхронизацию и завершает цикл;
  `try_start()` допускает только один запуск. После сна Windows (пауза тика ≥ 120 с)
  сроки пересчитываются с разнесением (`resume_stagger` 3 с), счётчики ошибок
  сбрасываются. Логи — через `tracing`: обезличенный `account` (`acct-xxxxxxxx`,
  `anonymize_account`), `duration_ms`, `stored`, `folders_total/failed`, `error_kind`,
  без имён папок, паролей и содержимого писем.
- `crates/rustmail-app/src/setup.rs` — менеджер создаётся один раз в `setup::on_setup`,
  уведомитель отправляет существующее событие Tauri `account-synced` (`AccountSynced`,
  перенесён в `commands/mod.rs`) только если фоновая синхронизация изменила данные
  (`stored/fetched/deleted > 0`); цикл запускается через `tauri::async_runtime::spawn`.
- `crates/rustmail-app/src/lib.rs` — на `RunEvent::Exit` вызывается
  `background_sync.request_shutdown()` (не блокирует выход).
- `crates/rustmail-app/src/commands/messages.rs`, `mail_send.rs` — ручные команды и
  фоновое обновление после отправки используют тот же `SyncCoordinator`
  (`SyncSource::Manual`); при занятой блокировке ручная команда по-прежнему возвращает
  `sync_busy`.
- Frontend не менялся: `App.svelte` уже слушает `account-synced`, фильтрует по
  активному аккаунту и вызывает `reloadAccounts(true)` (список, счётчики, выбранная
  папка и письмо сохраняются, черновик не затрагивается).
- `Cargo.toml` — к feature `tokio` добавлен `macros` (для `tokio::select!` в ядре).
- Тесты: 9 новых в `crates/rustmail-core/tests/sync.rs` (модуль `background_sync`):
  запрет второго запуска, координация ручной/фоновой блокировки, остановка на холостом
  ходу и во время синхронизации, backoff временных ошибок, максимальная пауза для
  `Authentication`, таймаут как временная ошибка, удаление/добавление аккаунтов,
  уведомление только при изменениях, отсутствие параллельных синхронизаций; плюс
  юнит-тест `SyncCoordinator`.
- IMAP IDLE и Windows-уведомления не реализованы (следующие этапы).
- Проверки: `cargo fmt --all -- --check`, `cargo check --workspace --offline`,
  `cargo clippy --workspace --all-targets --offline -- -D warnings`,
  `cargo test --workspace --offline`, `npm run check`, `npm run build`,
  node-тесты — см. отчёт по этапу.
- Визуально в браузере не проверялось (UI не менялся). На Windows 10 вручную: запуск
  без нажатия «Обновить» (первая синхронизация через ~5 с, далее каждые 15 мин),
  «Обновить папку» во время фоновой синхронизации (`sync_busy`), сон/пробуждение,
  удаление аккаунта.

Что изменилось в 0.40 (компактная компоновка MessageViewer):

- `src/lib/components/MessageViewer.svelte` — шапка письма сжата по вертикали:
  тема (17px) → строка «отправитель · дата» → получатель вторичной строкой 12px;
  отступы сокращены (padding 12/24/10, gap 2–6px).
- Единая панель действий `.toolbar`: Ответить (акцентная), Ответить всем,
  Переслать, рядом «В архив»/«В корзину»/«Разархивировать» в тех же группах,
  переключатель HTML/Текст прижат к правому краю той же строки; при нехватке
  ширины строки аккуратно переносятся (flex-wrap). Подсказки архивации/удаления
  и предупреждение о ссылках — под панелью.
- Карточка рассылки заменена на сворачиваемый `<details class="newsletter">`:
  в свёрнутом виде одна строка «Рассылка · имя списка · бейдж блокировки»,
  в развёрнутом — прежние метаданные и все действия (Отписаться, Все письма,
  Заблокировать/Разблокировать, страница архивной рассылки). Поведение
  One-Click, блокировки и просмотра не менялось.
- Панель внешних изображений компактнее (margin 6px 24px 0, padding 5px 10px);
  логика загрузки и настройки приватности не тронуты.
- HTML iframe по-прежнему занимает всё оставшееся пространство
  (`.body { flex: 1; min-height: 0 }`), внутренняя прокрутка, CID и вложения без изменений.
- Визуально не проверялось: браузерный preview недоступен в этой среде
  (приложение — Tauri, WebView2-компоненты не рендерятся в браузерном туле).
- Проверки: `npm run check` (0/0), `npm run build`, node-тесты — 123 pass / 0 fail,
  `cargo fmt --all -- --check`, `cargo check --workspace --offline` — зелёные.

Что изменилось в 0.39 (причина 100% CPU при открытии писем — реактивная петля `$effect`):

- Симптом: при открытии письма процесс RustMail (~38%) и WebView2 (~26%) мгновенно
  загружали CPU до 100%.
- Причина: в `src/lib/components/MessageViewer.svelte` эффект загрузки письма
  сбрасывал состояние отписки строкой `unsub = resetUnsubscribeState(unsub)`.
  Чтение `unsub` внутри `$effect` регистрировало его как зависимость, а присваивание
  нового объекта (с `seq + 1`) — как изменение: эффект перезапускался сам на себя.
  Компилятор Svelte 5.61 превращает это в `$.set(unsub, reset($.get(unsub)), true)`.
  Каждый перезапуск заново вызывал `getMessageBody` через IPC: десятки/сотни
  одновременных SQL-запросов, повторный разбор устаревших писем, чтение BlobStore,
  base64 CID-картинок, сборка HTML и передача больших строк в WebView, где каждое
  изменение `loadState` пересоздавало iframe. Svelte останавливает петлю
  `effect_update_depth_exceeded` (~1000 итераций во флаше), но все эти вызовы уже
  отправлены, а `loadState` от каждого «догоняющего» ответа снова обновляет
  компонент. Вывод 0.38, что циклов в `$effect` нет, был ошибочным.
- Исправлено: сброс читает состояние вне отслеживания —
  `resetUnsubscribeState(untrack(() => unsub))`; эффект снова зависит только от
  `messageId`. Поведение отписки, HTML, CSP, CID и вложений не менялось.
- Диагностика: `message_body` принимает `opId` (генерируется в эффекте открытия) и
  пишет debug-запись «открытие письма» с `op_id`, `message_id`, `get_ms`,
  `refresh_ms`, `body_ms`, `cid_ms`, `html_ms`, `total_ms`, `html_bytes`,
  `cid_images`, `attachments` — без содержимого писем и адресов. Число записей на
  одно открытие показывает, повторилась ли петля.
- Тест: `tests/unsubscribeState.test.ts` — «сброс отписки при открытии письма не
  создаёт реактивную петлю эффекта» (исходный guard на `untrack` в эффекте).
- Проверки: `cargo fmt --all -- --check`, `cargo check --workspace --offline`,
  `cargo clippy --workspace --all-targets --offline -- -D warnings`,
  `cargo test --workspace --offline` (все наборы зелёные, 0 failed),
  `npm run check` (0/0), `npm run build`, node-тесты — 123 pass / 0 fail.
- Не проверялось: реальная загрузка CPU на Windows 10 из этой среды не измерялась;
  нужно открыть несколько писем и убедиться в отсутствии роста CPU и в том, что на
  одно открытие приходится одна debug-запись «открытие письма».

Что изменилось в 0.38 (диагностика и исправление высокой загрузки CPU при старте):

- Симптом: пул SQLx выдавал серию предупреждений `acquired connection, but time to
  acquire exceeded slow threshold` (рост с 2.0 до ~2.4 с) сразу после строки
  «обслуживание хранилища завершено» — то есть на фазе первой синхронизации
  аккаунта, а не на обслуживании БД.
- Причина: `sync_mailbox` в `services/sync.rs` выполнял тяжёлую блокирующую работу
  (разбор MIME с base64/дезинфекцией HTML, файловый I/O BlobStore для сырца и
  вложений) прямо в асинхронной задаче. На машине с 4 логическими CPU это
  забивало воркеры tokio: задачи пула SQLx, обслуживающие `acquire`, не
  успевали выполняться, соединения выдавались с задержкой, отсюда серийные
  предупреждения. Конфигурация пула (`db.rs`: WAL, synchronous=Normal,
  busy_timeout, дефолтные max_connections/acquire_timeout) корректна и не
  менялась; соединения БД не удерживаются на время сетевых операций IMAP/SMTP
  (FETCH идёт до цикла записи, запись — короткие запросы на письмо).
- Исправлено: разбор MIME и все записи блобов (сырое письмо и вложения) в
  `sync_mailbox` вынесены в `tokio::task::spawn_blocking`; из «чистого» времени
  БД вычтено время блобов. Сетевой путь IMAP/SMTP, MIME-семантика и хранимые
  данные не менялись.
- Временная диагностика: `services/sync.rs` пишет в `rustmail::perf` warn
  «медленная запись письма в БД» (uid, store_ms, размер) при записи письма
  дольше 100 мс и debug-сводку по папке (`sync_mailbox_ms`, `database_update_ms`,
  `mime_parse_ms`, `blob_io_ms`, `slow_store_ms`). Это позволит по логам
  пользователя увидеть, какие операции остаются тяжёлыми.
- Frontend проверен на бесконечную реактивность: циклов `$effect → IPC → state →
  $effect` не найдено; загрузки списков имеют seq-защиту от устаревших ответов;
  недавний рефакторинг `unsubscribeState.ts` — чистый модуль состояния без IPC и
  не является причиной. Повторных вызовов синхронизации из реактивных
  обновлений не обнаружено.
- Не измерялось: фактическая загрузка CPU в Windows 10 из текущей среды не
  измерялась — нужен запуск приложения пользователем; диагностика выше
  предназначена для этого.
- Проверки: `cargo fmt --all -- --check`, `cargo check --workspace --offline`,
  `cargo clippy --workspace --all-targets --offline -- -D warnings`,
  `cargo test --workspace --offline` (все наборы зелёные, 0 failed),
  `npm run check` (0 ошибок/0 предупреждений), `npm run build`,
  node-тесты — 122 pass / 0 fail.

Что изменилось в 0.37 (исправление жизненного цикла состояния меню отписки):

- Раньше: диалог отписки в `MessageViewer.svelte` хранил состояние в отдельных
  переменных (`unsubOpen`, `unsubBusy`, `unsubOneClickAttempted`, `unsubOutcome`).
  `closeUnsubscribe` и `openUnsubscribe` сбрасывали только `unsubOutcome`, а признак
  отправленного One-Click POST (`unsubOneClickAttempted`) сбрасывался лишь при смене
  письма. Поэтому после ошибки и закрытия меню повторное открытие с выключенным
  подтверждением не могло запустить новый POST, а завершившийся после смены письма
  запрос мог записать результат в состояние другого письма.
- Теперь: жизненный цикл вынесен в чистый модуль `src/lib/unsubscribeState.ts`
  (`openUnsubscribeMenu`, `closeUnsubscribeMenu`, `resetUnsubscribeState`,
  `beginOneClick`, `beginUnsubscribeOperation`, `finishUnsubscribeOperation`).
  Закрытие меню, новое открытие и смена письма очищают результат, загрузку и признак
  попытки; при открытии старого результата нет; перед каждым запросом результат
  сбрасывается; счётчик `seq` отбрасывает устаревшие ответы; во время запроса меню не
  закрывается и повторный POST запрещён; в одном открытом меню One-Click POST
  выполняется не более одного раза. Открытие меню само по себе POST не отправляет —
  только явное нажатие «Отписаться» (при выключенном подтверждении) или кнопки в
  диалоге. Сетевая логика One-Click, HTTPS/TLS/SSRF и политика редиректов не менялись.
- Тесты: `tests/unsubscribeState.test.ts` — 8 node-тестов (ошибка/успех и повторное
  открытие, смена письма, устаревшие ответы, загрузка и запрет повторного POST, смена
  настройки подтверждения, отсутствие POST от самого открытия меню).

Что изменилось в 0.36 (Этап 6.7.1 — настройки приватности и безопасная обработка редиректа One-Click):

- Раньше: `adapters/https.rs` читал только строку статуса и любой 3xx возвращал как ошибку
  `redirected` («редиректы запрещены»), поэтому One-Click на письме Winline, где сервер
  отвечает перенаправлением, не выполнялся. HTTP-статус и `Location` не разбирались, и
  пользователь видел, что сервер «перенаправляет на HTTP».
- Теперь: клиент дочитывает заголовки 3xx и разбирает `Location` (регистр имени заголовка не
  важен). Разрешён ровно один шаг и только для 307/308 (POST сохраняется), если `Location`
  ведёт на тот же хост и тот же порт по `https`, без userinfo и управляющих символов.
  Перед вторым запросом цель заново проходит `parse_target`, проверку публичных IP после
  DNS-резолва и TLS. Отказ без повторного POST: переход на `http` или другую схему
  (`redirect_insecure`), другой домен (`redirect_cross_domain`), 301/302/303, другой порт,
  нет `Location`, цепочка редиректов (`redirected`). Cookie и авторизация не передаются,
  автоматических повторов при ошибке и неопределённом результате нет. Наружу (IPC/UI)
  отдаётся только `RedirectInfo { status, scheme?, host? }` — без пути, query и токенов.
- `OneClickOutcome` дополнен полем `redirect?: { status, scheme?, host? }`; для ошибок
  редиректа `http_status` заполняется статусом ответа. UI показывает: для небезопасного или
  неподдерживаемого адреса — «Сервер перенаправляет запрос на небезопасный или
  неподдерживаемый адрес. RustMail остановил отписку. Вы можете открыть сайт отписки вручную»;
  для другого домена — сообщение с доменом перехода и предложением открыть сайт вручную.
  Успехом считается только 2xx конечного ответа.
- Настройки приватности (миграция не требовалась, используется существующая таблица
  `settings`): `one_click_confirm` (по умолчанию `true`) и `auto_load_images` (по умолчанию
  `false`). Выключенное подтверждение — POST уходит сразу после нажатия «Отписаться»;
  включённое — диалог выбора способа и отдельное подтверждение. Открытие письма, синхронизация
  и фон POST не отправляют. Правило выбора действия вынесено в `initialUnsubscribeAction`
  (`src/lib/privacySettings.ts`).
- Раздел «Приватность» в `AccountManager.svelte` переоформлен в две карточки: «Подтверждение
  One-Click отписки» (подпись и чекбокс в одной строке, пояснение под ними) и «Внешние
  изображения» (компактная группа радиокнопок, пояснение и отдельное предупреждение под
  группой, примечание о CID). Сетка `auto-fit`, перенос на узком окне, текст пояснений
  `--text-muted` 13 px.
- Тесты: 18 unit-тестов `adapters::https` (HTTPS/HTTP/другой домен/другой порт/userinfo/
  301–303/цепочка/отсутствие `Location`, один POST на ответ, отсутствие утечки токена, нет
  Cookie/Authorization), 5 тестов исходов в `services/unsubscribe.rs`, node-тесты в
  `tests/privacySettings.test.ts` (оба режима подтверждения, «открытие письма не вызывает
  POST», сохранение после перезапуска, оба режима загрузки изображений).
- Реальный HTTP-статус и `Location` ответа Winline в этой среде не установлены (адрес с
  токеном конкретного письма недоступен). Проверка в Windows 10 не выполнялась.

Что изменилось в 0.35 (исправления Этапа 6.7 по итогам ручной проверки в Windows 10):

- Адрес отправителя: единая нормализация `normalized_sender_email`
  (`crates/rustmail-app/src/commands/newsletter.rs`) на базе существующего
  `parse_address_public` и `validate_email`. `NewsletterView.sender_email` теперь
  `Option<String>`: только чистый адрес (`news@winline.ru`) или `null`, сырой заголовок
  вида `winline <news@winline.ru>` в backend не передаётся. `sender_blocked` и фильтр
  писем по отправителю (`count_by_newsletter` / `list_by_newsletter`) сопоставляют чистый
  email с `from_addr` вида `Имя <адрес>` (LIKE с экранированием, без учёта регистра).
- One-Click: в 0.35 политика backend не менялась — редирект оставался ошибкой `redirected`,
  POST не повторялся, HTTP после HTTPS запрещён (в 0.36 добавлена ограниченная обработка
  HTTPS-редиректа 307/308 на тот же хост, см. выше). Текст ошибки объясняет, что отписка не
  подтверждена, и предлагает открыть сайт отписки; после открытия сайта в браузере UI
  прямо говорит, что RustMail не может проверить результат.
- AccountManager: раздел «Заблокированные отправители» всегда виден в карточке каждого
  аккаунта (раньше был скрыт за кнопкой-переключателем).

Что изменилось в 0.34: **Этап 6.7 — умное управление рассылками и отпиской.**

- Классификация (`adapters/newsletter.rs`): чистый разбор сырых заголовков List-* (RFC 2369 /
  2919 / 8058) с разворачиванием folding и отсечением управляющих символов; рассылка
  определяется по `List-ID`, `List-Unsubscribe` (+ подтверждающим сигналам `Precedence: bulk`,
  `List-Post` и др.) или `List-Unsubscribe-Post`; обычные личные письма не помечаются.
  `one_click = true` только при `List-Unsubscribe-Post` и валидном HTTPS-адресе в
  `List-Unsubscribe`. HTTPS-only проверка `validate_https_url` (без userinfo, пробелов и
  управляющих символов), mailto разбирается в адрес/тему/тело. Алгоритм классификации не
  менялся.
- Хранение: миграция `0011_newsletters.sql` — колонки `messages` (`list_id`, `list_name`,
  `unsub_https`, `unsub_mailto`, `unsub_one_click`, `list_archive`, `is_newsletter`,
  `newsletter_version`), индексы по `(account_id, list_id)` и `(account_id, from_addr)`,
  таблица `blocked_senders(account_id, email, created_at, PK(account_id, email), FK → accounts
  ON DELETE CASCADE)`. Старые миграции не менялись; `newsletter_version` обновляется лениво
  при открытии и переразборе письма. Блокировка хранит только нормализованный точный адрес —
  блокировка одного адреса не блокирует весь домен; письма не удаляются и провайдеру ничего
  не отправляется.
- Отписка: `services/unsubscribe.rs` строит `UnsubscribePlan` (`https_url`, `mailto`,
  `one_click`); One-Click (RFC 8058) выполняет `adapters/https.rs` — только HTTPS, только
  публичные IP (проверка после резолва), без редиректов и cookie, URL не логируются; ответ
  2xx — `ok`, таймаут/обрыв после отправки — `uncertain`, отказ — `failed`; сетевые ошибки и
  не-2xx не показываются как успешная отписка. HTTPS-ссылка и mailto открываются только после
  подтверждения в диалоге `MessageViewer.svelte` (`newsletter_open_mailto` вызывает
  `open_mailto_confirmed` только по кнопке диалога).
- IPC (`commands/newsletter.rs`, зарегистрированы в `lib.rs`): `newsletter_one_click`,
  `newsletter_open_mailto`, `newsletter_messages` (письма одной рассылки: по нормализованному
  `list_id`, иначе fallback по точному `from_addr`; limit clamp 1..500), `block_sender`,
  `unblock_sender`, `list_blocked_senders`. Frontend `api.ts`: `blockSender`,
  `unblockSender`, `listBlockedSenders`, `newsletterOneClick`, `newsletterOpenMailto`,
  `newsletterMessages`; типы `NewsletterMetaView`, `UnsubscribePlan`, `BlockedSenderView`,
  `NewsletterMessages`.
- UI: `MessageViewer.svelte` — блок «Информация о рассылке» (List-ID, имя списка, отправитель,
  архив), метка «Заблокирован», кнопки «Заблокировать/Разблокировать», диалог отписки с
  отдельными действиями HTTPS/mailto/One-Click и понятными исходами; если безопасного способа
  отписки нет, в блоке показывается подсказка `newsletter.unsubUnavailable`. `App.svelte` —
  режим просмотра всех писем рассылки. `AccountManager.svelte` — панель «Заблокированные» для
  каждого аккаунта: список загружается при открытии настроек и обновляется при раскрытии/после
  разблокировки, показываются адрес и дата блокировки, пустое состояние, загрузка, ошибка с
  повтором, подтверждение разблокировки (`role="alertdialog"`), защита от повторного нажатия;
  все строки локализованы в `src/lib/i18n.ts` (ключи `accounts.blocked*`).
- Тесты: Rust — юнит-тесты классификации в `adapters/newsletter.rs` и `adapters/https.rs`,
  `tests/repositories.rs::newsletter_metadata_roundtrip_and_filters` (метаданные и фильтры по
  `list_id`/отправителю); frontend `node --test` — 102 pass.
- Проверки на финальном коде: `cargo fmt --all -- --check`, `cargo check --workspace --offline`,
  `cargo clippy --workspace --all-targets --offline -- -D warnings`, `cargo test --workspace
  --offline`, `npm run check`, `npm run build`, `node --test --test-isolation=none
  tests/*.test.ts`.
- Известные ограничения: One-Click и отписка по HTTPS требуют сети и проверяются на реальных
  рассылках вручную; переход по HTTPS-ссылке отписки открывает системный браузер после
  подтверждения (сама отписка на сайте — на стороне сайта); панель заблокированных отправителей
  показывает только адрес и дату блокировки; массовой блокировки домена нет намеренно.
- Не проверено вручную: сценарии блокировки/разблокировки в WebView2, реальная отписка
  (HTTPS, mailto, One-Click) через Mail.ru и живую рассылку, визуальная проверка панели
  «Заблокированные» в окне Tauri на Windows 10 (в этой сессии браузерный инструмент и окно
  WebView2 недоступны).

Что изменилось в 0.33: **Этап 6.6 — ответы и пересылка писем (Reply / Reply All / Forward).**

- Backend: миграция `0010_draft_reply.sql` — в `drafts` добавлены `in_reply_to` (Message-ID
  исходного письма) и `references_header` (JSON-массив цепочки References). `Draft`/`DraftContent`
  получили `in_reply_to`/`references`; валидация в `DraftService::save` отсекает header injection
  (`normalize_message_id`: строгая форма `<local@domain>` без пробелов, управляющих символов и
  вторых `<>`, дубликаты References схлопываются без учёта регистра).
- Отправка: `OutgoingInput`/`OutboundMail` получили `in_reply_to`/`references`; `build_mime`
  (adapters/smtp.rs) ставит `In-Reply-To` и `References` только из проверенных значений; обычные
  письма и пересылка заголовки ответа не получают. BCC в видимые заголовки по-прежнему не пишется.
- Данные для ответа: `MessageBodyView` отдаёт `rfc_message_id` (Message-ID оригинала) и
  `html_fragment` — уже санитизированный ammonia фрагмент тела без iframe-обёртки.
- Frontend (`src/lib/compose.ts`): `buildReplyDraft(mode, source, account)` — Reply (To = From,
  CC/BCC пусты), Reply All (To = From+To, CC = CC, исключены свой адрес аккаунта (email +
  username, если это адрес) и дубликаты без учёта регистра, BCC не переносится), Forward (пустые
  получатели). Темы: `Re:`/`Fwd:` без повторного префикса (`withSubjectPrefix`). Цитата: plain —
  строки с `> `, HTML — `<blockquote>` из санитизированного фрагмента (или `<pre>` с
  экранированным текстом), служебные поля экранируются `escapeHtml`; для Forward — блок
  «Пересланное сообщение» с От/Дата/Кому/Копия/Тема. `inReplyTo`/`references` проходят через
  `toOutgoingMessage`/`draftToContentInput`/`draftFromDraftView` — черновик ответа
  восстанавливается без повторной цитаты и без повторного `Re:`.
- UI: `MessageViewer.svelte` — группа кнопок «Ответить / Ответить всем / Переслать» над архивом/
  удалением, защита от быстрого повторного нажатия (`replyOpening` + queueMicrotask), клавиатура
  — обычные кнопки; `App.svelte` — `openReplyComposer` открывает существующий Composer с
  `initialDraft` (новый проп; сохранение/автосохранение/удаление после отправки — без изменений).
- Тесты: Rust `tests/accounts.rs` (+2): `reply_adds_in_reply_to_and_references_without_bcc_leak`,
  `reply_rejects_header_injection_and_draft_persists_reply_headers`; `tests/repositories.rs`
  обновлён под новые поля. Frontend `tests/compose.test.ts` (+9): Reply/Reply All/Forward,
  исключение своего адреса и дубликатов, отсутствие повторных Re:/Fwd:, цитата plain/HTML,
  header injection, восстановление черновика без повторной цитаты, обычное письмо без заголовков.
  Новых тестовых файлов нет.
- Проверки на финальном коде: `cargo fmt --all -- --check`, `cargo check --workspace --offline`,
  `cargo clippy --workspace --all-targets --offline -- -D warnings`, `cargo test --workspace
  --offline`, `npm run check`, `npm run build`, `node --test --test-isolation=none
  tests/*.test.ts` — 102 pass, 0 fail.
- Известные ограничения: вложения исходного письма при Forward не копируются (пересылается
  только текст/HTML; безопасное копирование блобов — кандидат в отдельный этап 6.7); References
  ответа строится из Message-ID оригинала и его References только если они были сохранены при
  синхронизации (сейчас хранится только собственный Message-ID письма — цепочка может быть
  неполной для старых писем, ответ остаётся корректным).
- Не проверено вручную: сценарий Reply/Reply All/Forward в WebView2 (`npm run tauri dev`),
  реальная отправка ответа через Mail.ru с заголовками In-Reply-To/References.

---

Что изменилось в 0.32: **Этап 6.5 — вложения при отправке писем. Документация приведена в
соответствие с фактическим кодом; логика приложения не менялась (кроме исправления
устаревшего комментария с лимитами в `draft_attachments.rs`).**

- Хранение: миграция `0009_draft_attachments.sql` — таблица `draft_attachments` (id,
  draft_id → `drafts` ON DELETE CASCADE, blob_sha256, file_name, mime_type, size CHECK ≥ 0,
  created_at, UNIQUE (draft_id, blob_sha256, file_name), индекс по draft_id). Содержимое файла в
  SQLite не хранится — только content-addressed блоб в `BlobStore` (`blobs/<aa>/<sha256>`).
- `DraftAttachmentService` (`services/draft_attachments.rs`): приём файла из frontend, лимиты
  проверяются до чтения — 15 МБ на файл, 20 вложений на черновик, 20 МБ суммарно; имя и MIME
  определяет backend (`sanitize_file_name`, `detect_mime`, подсказка frontend вторична,
  неизвестное — `application/octet-stream`); `BlobRepo::upsert` идемпотентно регистрирует блоб
  и снимает метку сироты; дубликат (тот же блоб + имя в черновике) возвращает существующую
  запись. `list` и `remove`; пустой файл (0 байт) допускается.
- Связь с черновиками: `DraftRepo` хранит метаданные вложений (`insert_attachment`,
  `list_attachments`, `delete_attachment`; у `Draft` поля вложений нет — они читаются отдельно
  по `draft_id`), удаление черновика удаляет вложения каскадом; вложения переживают перезапуск
  (SQLite + блобы на диске).
- IPC: `attach_draft_file`, `list_draft_attachments`, `remove_draft_attachment`
  (`commands/drafts.rs`); frontend `api.ts` (`attachDraftFile`, `listDraftAttachments`,
  `removeDraftAttachment`); `Composer.svelte` — кнопка «Прикрепить файл» (мультивыбор,
  добавление порциями), чипы с типом/размером (переиспользованы хелперы
  `attachmentTypeLabel`/`attachmentsTotalSize`/`mergeAttachment`/`formatByteSize`), ошибки
  лимитов до вызова backend.
- Отправка: `send_message(request, draft_id)` читает вложения из `BlobStore`; отсутствующий блоб
  → ошибка `blob_missing`, письмо не отправляется, черновик с вложениями сохранён. MIME
  (`adapters/smtp.rs::build_mime`): без вложений — как в 6.3; с вложениями — `multipart/mixed`
  (тело — `multipart/alternative` при text+html или одиночная часть text/html / text/plain,
  вложения — `Content-Disposition: attachment`, имена кодирует lettre RFC 2047/2231), BCC в
  заголовки не попадает. Удаление черновика и вложений — только после подтверждённого `Sent`;
  при ошибке отправки черновик и вложения остаются.
- Жизненный цикл блобов: `draft_attachments.blob_sha256` — третий вид активных ссылок в GC
  (§10.5 architecture.md); блоб вложения не удаляется, пока оно существует, и очищается GC
  после удаления вложения (окно сироты 24 ч).
- Аудит миграции 0009: описание в architecture.md §14.10 совпадает с фактическим SQL; миграция
  не менялась.
- Аудит тестов: сценарии этапа покрыты в Rust (`tests/accounts.rs`: добавление/дедупликация/
  удаление/восстановление после перезапуска — `draft_attachments_add_dedupe_remove_and_restore_after_restart`,
  лимиты и пустой файл, `mail_send_mime_mixed_with_attachments_keeps_alternative_and_hides_bcc`,
  `mail_send_failure_keeps_draft_and_its_attachments`; `tests/maintenance.rs`:
  `draft_attachment_blob_is_referenced_until_attachment_removed`; `tests/repositories.rs`:
  вложения в репозитории черновиков). Во frontend тестах хелперы вложений только импортировались;
  добавлены 2 теста в `tests/compose.test.ts` (`attachmentTypeLabel`,
  `attachmentsTotalSize`/`mergeAttachment`). Новых тестовых файлов нет.
- Документация: `docs/PROJECT_STATE.md` → 0.32, `docs/architecture.md` → 0.18 (новый §14.10,
  обновлены §10.5, §14.8, §14.9).
- Проверки на финальном коде: `cargo fmt --all -- --check`, `cargo check --workspace --offline`,
  `cargo clippy --workspace --all-targets --offline -- -D warnings`, `cargo test --workspace
  --offline` (все наборы ok, 0 failed), `npm run check` (0 errors, 0 warnings), `npm run build`,
  `node --test --test-isolation=none tests/*.test.ts` — 88 pass, 0 fail.
- Известные ограничения: суммарный размер вложений ограничен 20 МБ (лимит письма SMTP с base64
  ~35 МБ и лимит Mail.ru); прогресса передачи и возобновления нет; inline/CID-изображения в
  HTML-теле при отправке не поддерживаются; черновик, синхронизируемый в IMAP APPEND, уходит без
  вложений (вложения живут локально до отправки).
- Не проверено вручную: реальная отправка письма с вложениями через Mail.ru SMTP и отображение
  вложений у получателя; визуальная работа кнопок/чипов в WebView2; дедупликация и удаление
  файлов в пользовательской БД после перезапуска приложения.

Что изменилось в 0.31: **завершающий аудит Этапа 6.4 — система черновиков. Код приложения не
менялся, добавлены только тесты и документация.**

- Аудит покрытия: до аудита черновики не были покрыты тестами вообще (ни в Rust, ни в TS).
  Добавлены тесты в существующие файлы, новых тестовых файлов нет.
- Rust (`crates/rustmail-core/tests/repositories.rs`, +2): полный цикл репозитория черновиков —
  создание, чтение всех полей (To/CC/BCC/Subject/body/bodyHtml/format), несколько черновиков,
  упорядочивание по свежести, `set_sync_error`/`mark_synced` (успех сбрасывает ошибку),
  `update_content` (сохраняет ID, Message-ID и серверные метаданные, неучётный — `NotFound`),
  удаление с повторным `NotFound`; и восстановление черновика после закрытия и повторного
  открытия БД (перезапуск приложения).
- Rust (`crates/rustmail-core/tests/accounts.rs`, +5): сервис черновиков на фейковых
  IMAP-портах — сохранение/обновление/несколько черновиков/валидация размера и темы/чужой
  аккаунт не перезаписывает; отсутствие папки Drafts → `LocalOnly` с `sync_error` и целым
  локальным черновиком; ошибка APPEND → `Failed`, локальный черновик и HTML не теряются;
  повторная синхронизация без дубликатов (новый APPEND → удаление старой копии по UID), флаг
  `\Draft`, стабильный Message-ID в MIME, fallback-поиск папки «Черновики» по имени без
  SPECIAL-USE (Mail.ru); APPEND без ответа UID → `Synced`; недоступность серверного удаления —
  не мешает удалить черновик локально.
- TS (`tests/compose.test.ts`, +5): `DraftAutosave` — debounce объединяет быстрые изменения,
  одно сохранение одновременно с досылкой последних изменений, отбрасывание устаревших
  результатов, ошибка сохранения видна и повторяется, `flush`/`cancel`, потеря изменения при
  ошибке исключена.
- TS (`tests/archiveAction.test.ts`, +3): правило показа кнопки «Удалить» — доступна в обычных
  папках (включая спам и архив), скрыта в корзине и черновиках, без папки «Корзина» — подсказка.
- Кнопка «Удалить» (`MessageViewer.svelte` + `App.svelte`) проверена по коду: вызывает
  `runBulk("trash")` → `move_messages` (перенос в корзину, не безвозвратное удаление), защищена
  от повторного нажатия (`bulkBusy`), ошибки показываются (`bulkError`, частичный успех —
  `bulk.partialMoved`), после успеха `reloadAccounts(true)` обновляет список, счётчики и
  открытую панель. Поведение не менялось.
- Отправка и удаление черновика после подтверждённой отправки (`send_message(draftId)`,
  удаление только при `SendReport::Sent`) остаются на уровне IPC-команды Tauri и юнит-тестами
  не покрыты — проверяется вручную.
- Не проверялось вручную: синхронизация черновиков с реальным Mail.ru Drafts, автосохранение и
  список черновиков в WebView2 (визуально).

Что изменилось в 0.30: **измерения этапов отправки и неблокирующее обновление после отправки.**

- Причина задержки: `send_message` ждал завершения `refresh_after_send` (полная инкрементальная
  синхронизация аккаунта по всем папкам, каждая — отдельное IMAP-соединение/TLS/LOGIN) до
  возврата ответа в Composer; `html5ever: foster parenting not implemented` возникают позже, при
  синхронизации, когда `ammonia`/`html5ever` очищает HTML уже полученных писем (табличная
  вёрстка) — на скорость не влияют.
- Измерения (tracing, цель `rustmail::perf`, только миллисекунды и счётчики, без содержимого и
  адресов): `validation_ms`, `sanitize_html_ms`, `mime_build_ms`, `smtp_total_ms`, `imap_append_ms`,
  `send_total_ms`; `smtp_connect_ms` (TLS+EHLO+AUTH вместе — lettre не разделяет AUTH) и
  `smtp_send_ms`; `folder_discovery_ms`, `mailbox_sync_ms`, `database_update_ms` (без разбора
  MIME), `mime_parse_ms`; `refresh_after_send_ms`, `send_message_total_ms`.
- Оптимизация: обновление после отправки вынесено в одну фоновую задачу `tokio` в
  `commands/mail_send.rs`; ответ Composer приходит сразу после SMTP + APPEND, событие
  `account-synced` отправляется по завершении фоновой синхронизации. Блокировка синхронизации
  общая; при занятой блокировке обновление пропускается (отправка не страдает). SMTP и APPEND
  не менялись, повторной отправки нет.
- Ограничения: отдельное время `smtp_auth_ms` недоступно через lettre; измерения сняты в
  реальном запуске только после ручной отправки на Mail.ru.

Что изменилось в 0.29: **исправлено обновление папок, списков писем и счётчиков после отправки и при синхронизации аккаунта.**

- Первопричина отсутствия Sent после отправки: `send_message` завершался сразу после
  `MailSendService::send` (SMTP + APPEND), не синхронизируя локальную БД, а Composer после
  отправки не сообщал `App.svelte` о необходимости перечитать данные. Письмо появлялось только
  после ручного обновления папки.
- Первопричина отсутствия Spam и свежих счётчиков: после отправки не запускалась никакая
  синхронизация; кроме того, `SyncService::sync_account` обходил только уже известные локальные
  папки и не запрашивал `LIST`, поэтому новые/изменённые папки на сервере не обнаруживались
  синхронизацией аккаунта (отдельный `refresh_account_mailboxes` обновлял только список, без
  содержимого).
- Ядро (`services/mail_send.rs`): `refresh_after_send(sync, account_id, report, on_progress)` —
  запускает `SyncService::sync_account` только для `SendReport::Sent { copy: SentCopy::Saved }`
  (APPEND подтверждён). Ошибка обновления возвращается как текст и не меняет результат
  отправки; повторной SMTP-отправки и APPEND нет.
- Ядро (`services/sync.rs`): `SyncService` получил зависимость `ImapProbe`; `sync_account`
  сначала обновляет список папок через `LIST` (`MailboxRepo::upsert`: имя/роль/разделитель;
  курсоры и счётчики существующих папок сохраняются), затем инкрементально синхронизирует все
  папки, включая новые, по существующим курсорам `UIDVALIDITY`/`last_uid`, и пересчитывает
  `total_count`/`unread_count`. Синхронизация одной папки (`sync_mailbox`) по-прежнему не
  является синхронизацией аккаунта и другие папки не трогает.
- IPC (`commands/mail_send.rs`): после подтверждённой отправки и локального обновления
  отправляется событие `account-synced { accountId }`. Если блокировка синхронизации занята,
  локальное обновление пропускается (отправка не страдает). Frontend (`api.ts` —
  `onAccountSynced`, `App.svelte`) перечитывает папки/счётчики и открытую папку с сохранением
  выбранного письма (`reloadAccounts(true)`); ошибка UI-обновления не влияет на отправку.
- Тесты Rust: `tests/accounts.rs` +2 (`mail_send_refresh_makes_sent_copy_visible_immediately_without_duplicates`,
  `refresh_after_send_error_keeps_sent_report_without_resend`); `tests/sync.rs` +3
  (`sync_account_discovers_spam_and_updates_folders_and_counts`, `folder_sync_is_not_account_sync`,
  `repeated_account_sync_does_not_duplicate_and_updates_unread_counts`).
- Известные ограничения: фоновой службы/IDLE нет — обновление после отправки выполняется один
  раз; если Mail.ru доставит письмо в «Спам» позже завершения этого обновления, оно появится
  после следующей синхронизации аккаунта. Ручная проверка на живом Mail.ru (Sent, Spam,
  счётчики после отправки) ещё не выполнялась.

Что изменилось в 0.28: **реализован Этап 6.3 — реальная SMTP-отправка писем.**

- SMTP-конфигурация аккаунта: отдельная от IMAP, хранится в колонках `smtp_host`, `smtp_port`,
  `smtp_security`, `smtp_username`, `smtp_auth` (миграция `0007_smtp_settings.sql`, БД больше не
  менялась). Валидация: имя сервера, порт 1–65535, режим только `tls` (implicit TLS, порт 465) или
  `starttls` (порт 587); незашифрованное соединение не поддерживается. Сервис —
  `AccountService::set_smtp_settings`; пустой пароль сохраняет ранее записанный секрет.
- Отдельный SMTP-секрет: `rustmail-smtp:<account_id>` в том же SecretStore
  (Windows Credential Manager, `adapters/secrets.rs`), независим от IMAP-секрета
  `rustmail:<account_id>`; удаляется вместе с аккаунтом. `SmtpCredentials` и
  `SmtpSettingsInput` не выводят пароль в `Debug`; в IPC возвращается только `has_password`.
- Транспорт `adapters/smtp.rs` (`SmtpTransport`, trait `MailTransport` в `ports/mail.rs`):
  lettre 0.11 + rustls, обязательная проверка сертификата, AUTH PLAIN/LOGIN; перед передачей
  письма — `test_connection`, чья ошибка точно означает «письмо не отправлялось, повтор безопасен».
  Постоянные/временные ошибки сервера — обычная ошибка; обрыв соединения после начала передачи —
  `DeliveryOutcome::Indeterminate` (письмо могло быть принято, решение о повторе — за
  пользователем; автоматических повторных отправок нет).
- Сервис `services/mail_send.rs` (`MailSendService`): backend-валидация (`OutgoingInput`:
  From, To, CC, BCC, тема, text/html), адреса — ровно один `@`, без пробелов и управляющих
  символов (защита от CRLF-инъекций), заголовки без CR/LF; хотя бы один получатель из
  To/CC/BCC; отсутствие SMTP-настроек или секрета — понятные ошибки `CoreError::Invalid` до
  сети. MIME собирает `build_mime` (multipart/alternative при text+html, RFC 2047 для Unicode-тем,
  BCC участвует в SMTP-конверте, но не пишется в видимые заголовки); лимит 20 МБ
  (`MAX_MESSAGE_BYTES`).
- Сохранение копии в «Отправленные» — независимо от успеха SMTP: после подтверждённой доставки
  MIME-письмо загружается через IMAP APPEND (`ImapAppend`, адаптер `adapters/imap`) в папку роли
  Sent; ошибка APPEND, отсутствие папки или IMAP-секрета возвращает `SendReport::Sent` с
  `SentCopy::Failed`/`NoSentFolder` и НЕ считается неудачей отправки — повторная отправка не
  выполняется.
- IPC (`crates/rustmail-app/src/commands/mail_send.rs`): `set_smtp_settings`,
  `verify_smtp_settings`, `send_message` (возвращают `AccountView`/`SendReport`). Frontend:
  `types.ts`, `api.ts`, `mailSend.ts`, формы SMTP в `AccountManager.svelte`, реальная кнопка
  «Отправить» с состояниями «Отправляю…» и панелями результата в `Composer.svelte`, новые строки
  `i18n.ts`.
- Тесты Rust: `tests/accounts.rs` +6 (`mail_send_*`): валидация адресатов и пустой список
  получателей, MIME multipart/alternative + Unicode-тема + очистка HTML + BCC только в конверте,
  отсутствие SMTP-настроек и секрета, неопределённый итог без повтора и без копии, успех при
  ошибке APPEND без повтора, APPEND в папку Sent. Транспорт и APPEND — фейки, сети нет.

Известные ограничения и непроверенные сценарии Этапа 6.3 (НЕ считать проверенной отправку):
- Реальная отправка через Mail.ru (`smtp.mail.ru:465` implicit TLS, STARTTLS 587) пользователем
  ещё не проверена.
- Вложения при отправке не поддерживаются (письма без вложений), это отдельная задача.
- Черновики на сервере и локальном хранилище не реализованы (Этап 6.4 и далее).
- Не проверено вручную: verify-подключение к живому серверу, поведение при обрыве TLS-сессии
  (неопределённый итог) на реальном SMTP, копия в «Отправленных» на живом IMAP.

Что изменилось в 0.27: **исправлено состояние панели WYSIWYG-редактора при нескольких одновременно активных модификаторах (`BodyEditor.svelte`, `richEditor.ts`).** Первопричина: при схлопнутом курсоре состояние всех кнопок пересчитывалось только через `document.queryCommandState` после каждой команды, а WebView2/Chromium после следующей команды перестаёт сообщать состояние предыдущей — панель теряла ранее включённый формат, а `selectionchange`/`input` его окончательно сбрасывали. Теперь три слоя разделены: фактический DOM у курсора (`collectTagChains` + `summarizeFormats`), независимое намерение для следующего ввода (`FormatIntent` — отдельный флаг на каждый формат, `toggleFormatIntent`, `effectiveFormatOn`) и визуальное состояние (`mergeFormatStates`: при схлопнутом курсоре намерение перекрывает DOM по каждому формату отдельно, при выделении — только DOM). `pendingIntent` привязан к позиции курсора (`sameCaret`, `pendingCaret`): при перемещении курсора, смене режима Текст/HTML, вставке и после ввода текста намерение сбрасывается и панель синхронизируется с реальным DOM; `queryCommandState` для кнопок больше не используется; `contenteditable` не перерисовывается. Тесты `tests/compose.test.ts`: +11 на комбинации Bold+Italic, Bold+Italic+Underline, четыре модификатора, отключение одного из нескольких, ввод текста и синхронизацию с DOM, перемещение курсора, выделение, независимость форматов. Что изменилось в 0.26: **исправлена задержка активного состояния кнопок WYSIWYG-панели (`BodyEditor.svelte`): при схлопнутом курсоре состояние теперь берётся из `document.queryCommandState` (`richEditor.ts`: `COMMAND_FOR_FORMAT`, `summarizeCommandStates`) сразу после команды форматирования, а не по цепочкам тегов DOM, где тега ещё нет до ввода текста; при выделенном тексте расчёт по DOM сохранён.** Что изменилось в 0.25: **доработка Этапа 6.2 — редактор стал WYSIWYG, панель инструментов перенесена вниз, предпросмотр стал отдельным включаемым режимом (SMTP, черновики и вложения по-прежнему не реализованы; Этап 6.3 не начинался).**
`src/lib/components/BodyEditor.svelte` переписан: форматирование (жирный, курсив, подчёркивание, зачёркивание, списки, ссылки, удаление форматирования, отмена/повтор) применяется `document.execCommand` прямо в `contenteditable` и сразу видно в области редактирования — открывать предпросмотр для обновления не нужно; после применения курсор остаётся на месте. Панель инструментов: снизу области редактирования (как в привычных почтовых клиентах), кнопки 36×34 px с SVG-иконками, подсказками (`title` + `aria-label`) и разделителями между группами (начертание / списки / действия); активное состояние — `aria-pressed` + акцентная рамка/фон, смешанное форматирование в выделении — пунктирная рамка (`data-mixed`). Выделение не теряется при нажатии кнопок: `onmousedown preventDefault` на кнопках панели + сохранение/восстановление `Range` (`saveSelection`/`restoreSelection`/`exec`). Активное состояние обновляется по `selectionchange` (подписка снимается при уничтожении), `input`, `focus`, `keyup`, `mouseup`. Режимы «Текст»/«HTML» и подтверждение упрощения при переходе в plain сохранены. Предпросмотр больше не вторая колонка: включается/выключается кнопкой в панели, показывается отдельным блоком ПОД редактором во всю ширину и обновляется реактивно с задержкой 300 мс при каждом изменении `html`/`text` — всегда показывает актуальное письмо; iframe по-прежнему `sandbox="allow-same-origin"` без `allow-scripts`, документ из `previewDocumentHtml`, внешние ресурсы не грузятся. Модель и поля Composer (From/To/CC/BCC/Subject) не менялись. Новый модуль `src/lib/richEditor.ts`: чистая логика состояния кнопок (`summarizeFormats` по цепочкам тегов: on/off/mixed, теги `b/strong`, `i/em`, `u/ins`, `s/strike/del`, `ul`, `ol`) + тонкая DOM-обёртка `collectTagChains` (TreeWalker по выделению, лимит 300 узлов); без новых зависимостей, без редакторских библиотек. Локализация: `compose.undo`, `compose.redo`, `compose.formatGroup*`. Тесты: `tests/compose.test.ts` дополнен 9 тестами сводки состояния (on/off/mixed, strong/em, s/del, ul/ol, регистр тегов). Проверки 17.12.2026: `cargo fmt --all -- --check`, `cargo check --workspace --offline`, `cargo test --workspace --offline`, `cargo clippy --workspace --all-targets --offline -- -D warnings`, `npm run check` (0/0), `npm run build`, `node --test --test-isolation=none tests/*.test.ts` (57/57) — зелёные. Требуется ручная проверка в WebView2: реальное поведение `contenteditable`/Selection API и визуальная вёрстка на 390 и 1280 px агентской средой не проверялись (браузерные инструменты в сессии недоступны). Ограничение: смешанное состояние (`mixed`) определяется по цепочкам тегов выделенных текстовых узлов и не различает inline-стили (`style="font-weight:bold"`) — при `styleWithCSS=false` это нештатный путь.

Что изменилось в 0.24: **Этап 6.2 — редактор содержимого письма (SMTP, черновики и вложения не реализованы; Этап 6.3 не начинался).**
`src/lib/components/BodyEditor.svelte` — отдельный компонент тела письма, встроен в `Composer.svelte` вместо прежнего `textarea`; поля From/To/CC/BCC/Subject не менялись. Режимы «Текст» и «HTML»: переключение plain → rich строит HTML из текста (абзацы, экранирование); rich → plain при наличии разметки спрашивает подтверждение и лишь затем заменяет plain-текст результатом конвертации, исходный HTML при этом остаётся в `draft.bodyHtml`. Панель форматирования (только в HTML-режиме): жирный, курсив, подчёркивание, зачёркивание, маркированный и нумерованный список, ссылка, удаление форматирования — через `document.execCommand` с `styleWithCSS=false`, без новых зависимостей; вставка из буфера идёт как plain text. Ссылка: диалог с полем URL, закрытый список схем `http:`, `https:`, `mailto:` (через `new URL`), опасные схемы отклоняются с сообщением; при выделенном тексте создаётся `<a>`, иначе вставляется адрес ссылкой. Предпросмотр — правая/нижняя панель с iframe `sandbox="allow-same-origin"` (без `allow-scripts`), `srcdoc` из `previewDocumentHtml`, без загрузки внешних ресурсов; CSP и sandbox входящих писем не менялись. Модель (`src/lib/compose.ts`): `ComposeDraft.body` (plain), `bodyHtml` (HTML отдельно), `bodyFormat`; `toOutgoingMessage` отдаёт активное представление; добавлены `isSafeUrl`, `escapeHtml`, `textToHtmlParagraphs`, `htmlToPlainText`, `htmlHasContent`, `htmlDiffersFromText`, `previewDocumentHtml`, `sanitizeOutgoingHtml` (скрипты, `on*`, `javascript:`/`data:`-href, `iframe`/`object`/`embed`/`form`/`base`/`meta`/`link`, `src` удаляются). Локализация — `compose.*` в `src/lib/i18n.ts`. Тесты: `tests/compose.test.ts` (схемы URL, конвертация, очистка HTML, предпросмотр, независимость режимов, пустое содержимое, грязность черновика). Реальная отправка не вызывается. Проверки 17.12.2026: `cargo fmt --all -- --check`, `cargo check --workspace --offline`, `cargo test --workspace --offline`, `cargo clippy --workspace --all-targets --offline -- -D warnings`, `npm run check`, `npm run build`, `node --test --test-isolation=none tests/*.test.ts` (48/48) — зелёные. Не проверено в реальном браузере/окне: поведение `execCommand` и предпросмотра визуально — браузерные инструменты в сессии недоступны.

Что изменилось в 0.23: **Этап 6.1 — интерфейс создания письма (SMTP, черновики и отправка не подключены; Этап 6.2 не начинался).**
Кнопка «Написать» в верхней панели (`src/App.svelte`) открывает редактор `src/lib/components/Composer.svelte` поверх основного окна (без отдельного окна). Поля: «От кого» (список подключённых аккаунтов при нескольких, иначе фиксированный отправитель), «Кому», «Копия» и «Скрытая копия» (показываются по кнопке или при наличии адресов), «Тема», многострочный текст письма. Адресаты вводятся тегами: Enter / запятая / точка с запятой добавляют адрес, Backspace в пустом поле удаляет последний, крестик удаляет тег; поддерживается формат `Имя <a@b.ru>` и несколько адресов сразу, дубликаты отбрасываются, некорректные фрагменты остаются в поле с понятной ошибкой. При закрытии (кнопка, «Закрыть», Escape) с несохранёнными данными показывается подтверждение «Закрыть без сохранения?». Кнопка «Отправить» реальную отправку не выполняет и успех не имитирует: она проверяет готовность письма (отправитель, непустой «Кому», корректные адреса) и сообщает, что SMTP ещё не подключён.
Архитектура: `src/lib/compose.ts` — модель `ComposeAddress` / `ComposeBody` (`text/plain` | `text/html`, не привязана к редактору) / `OutgoingMessage` (from, to, cc, bcc, subject, body), UI-состояние `ComposeDraft`, функции разбора и проверки адресов, `toOutgoingMessage`, `isDraftDirty`, `composeValidationErrors`. Новых зависимостей, IPC-команд и изменений схемы БД нет; реальная отправка не вызывается. Все строки — через `src/lib/i18n.ts` (`compose.*`). Тесты: `tests/compose.test.ts`. Проверки 17.12.2026: `cargo fmt --all -- --check`, `cargo check --workspace --offline`, `cargo test --workspace --offline`, `cargo clippy --workspace --all-targets --offline -- -D warnings`, `npm run check`, `npm run build`, `node --test --test-isolation=none tests/*.test.ts` — зелёные. Не проверено визуально в окне: браузерные инструменты в сессии недоступны.

Что изменилось в 0.22: **реализована разархивация (возврат письма из «Архива» во «Входящие»; Этап 6 не начинался).**
Первопричина: разархивации не было ни в backend, ни в UI. `SyncService::move_messages` принимал только `archive`/`trash`, `restore_from_trash` работал лишь с папкой `trash` и возвращал в исходную папку, а UI (`archiveActionState`, `MessageViewer.svelte`, панель выбранных в `App.svelte`) считал папку `archive` неучастником архивации и не показывал никакой обратной операции. Ручная проверка на Mail.ru подтвердила: «Аккаунты»/фолбэк уже дают роль `archive`, письмо архивируется, но вернуть его было нечем.
Исправление: `move_messages` принимает цель `inbox`; целевая папка ищется по роли `inbox` (атрибут `\Inbox` из `LIST`, а при его отсутствии — существующее безопасное правило по `remote_key == INBOX`), без папки — `NotFound` «папка «Входящие» не найдена…» без локальных изменений. После успешного IMAP MOVE письмо переносится в локальной привязке, счётчики пересчитываются, следующий ресинк «Входящих» сопоставляет письмо по блобу и обновляет UID без дублей. `restore_from_trash` не изменялся — это отдельная операция. Frontend: `unarchiveActionState` в `src/lib/archiveAction.ts`; кнопка «Вернуть во входящие» в шапке открытого письма из архива и массовая кнопка в панели выбранных (одно/несколько/вся папка), «В архив» в архиве не показывается; при отсутствии Inbox — подсказка `bulk.noInboxFolder`. IPC-контракт не менялся (`move_messages`/`move_mailbox_messages` с `targetRole: "inbox"`), схема БД не менялась.
Тесты: `tests/sync.rs` — одиночная/массовая разархивация с проверкой `MOVE` в `INBOX`, меток, счётчиков и ресинка без дублей с обновлением UID; отсутствие Inbox; раздельные цели разархивации и восстановления из корзины; `tests/archiveAction.test.ts` — правила кнопок в Archive/Inbox/Trash/Spam, подсказка без Inbox, `bulkTarget` для `unarchive`. Проверки 17.12.2026: `cargo fmt --all -- --check`, `cargo check --workspace --offline`, `cargo test --workspace --offline`, `cargo clippy --workspace --all-targets --offline -- -D warnings`, `npm run check`, `npm run build`, `node --test --test-isolation=none tests/*.test.ts` — зелёные. Не проверено вручную на реальном Mail.ru: кнопка «Вернуть во входящие» в открытом письме и в массовом выделении, реальный IMAP MOVE из папки архива Mail.ru во «Входящие», отсутствие дублей после синхронизации на живом ящике.

Что изменилось в 0.21: **исправлено определение папки архива для IMAP без `\Archive` (Этап 6 не начинался).**
Первопричина: `folderLabel` (`src/lib/folderTree.ts`) подписывал английское имя `Archive`/`Archives` как «Архив» независимо от роли, а роль `archive` выставлялась только по special-use атрибуту `\Archive` из `LIST`. Mail.ru в `LIST` этот атрибут не присылает, поэтому в боковой панели была папка «Архив», но `hasArchiveFolder` (роль `archive`) был `false`: кнопка скрыта, показывалось сообщение об отсутствии папки, `SyncService::move_messages` возвращал `NotFound`.
Исправление: в `domain/mailbox.rs` добавлены `is_archive_folder_name(name, delimiter)` (только верхнеуровневое имя, регистр не важен: `archive`, `archives`, `архив`, `архивы`; вложенные `Work/Archive` не подходят) и `resolve_archive_index` (явная роль `archive` из SPECIAL-USE всегда приоритетна; без неё архивом считается ровно одна пользовательская папка с подходящим именем, при двух кандидатах архив не выбирается; папки с ролями inbox/sent/drafts/trash/spam/all исключены). Fallback применяется в `parse_list_responses` (`adapters/imap/proto.rs`, при следующем обновлении папок роль сохраняется в БД), в `AccountService` (эффективная роль для старых записей без миграции БД) и в `SyncService::move_messages` (одиночная и массовая архивация используют реальный `remote_key` целевой папки; без папки — `NotFound` с предложением обновить список папок). IMAP `CREATE` в архитектуре отсутствует — автоматическое создание папки не добавлено. Frontend: из `KNOWN_NAME_KEYS` убраны `archive`/`archives`, метка «Архив» теперь берётся только из роли; отображаемое имя, `remoteKey`, `id` и роль остаются раздельными.
Тесты: `domain::mailbox` (однозначность/вложенность/конфликты ролей), `proto` (SPECIAL-USE `\Archive` при нестандартном имени `Keeper`, fallback для `Archive` и UTF-7 «Архив», отсутствие ложного выбора Trash/Junk/вложенных/неоднозначных), `tests/accounts.rs` (эффективная роль в `AccountView`), `tests/sync.rs` (архивация одного и всей папки для legacy-папок `Archive` и «Архив» без special-use; отсутствие архива не выбирает Trash/Junk и не двигает письма), `tests/folderTree.test.ts` (метка по роли, а не по имени). Проверки 17.12.2026: `cargo fmt --all -- --check`, `cargo check --workspace --offline`, `cargo test --workspace --offline`, `cargo clippy --workspace --all-targets --offline -- -D warnings`, `npm run check`, `npm run build`, `node --test --test-isolation=none tests/*.test.ts` (30/30) — зелёные. Не проверено вручную на реальном Mail.ru: формат `LIST` (сообщает ли сервер `\Archive` или только имя папки), отображение кнопки «В архив» после запуска на существующей БД без обновления папок и сам IMAP `MOVE` в архив.

Что изменилось в 0.20: **кнопка архивации, единая семантика вложений и фильтр списка (Этап 6 не начинался).**
Причина, почему кнопка «В архив» не была видна: она находилась только в панели выбранных писем (`src/App.svelte`), которая появляется после отметки чекбоксов (клик по строке открывает письмо, но не выделяет его), а при отсутствии папки с ролью `archive` кнопка молча скрывалась. Теперь `src/lib/archiveAction.ts` задаёт правила: в обычных папках кнопка есть и в шапке открытого письма (`MessageViewer.svelte`, архивация одного письма), и в панели выбранных (одно/несколько/вся папка); в корзине, спаме и архиве скрыта; если папки `archive` нет — показывается сообщение `bulk.noArchiveFolder` вместо кнопки, ядро по-прежнему возвращает `NotFound`. После операции список и счётчики обновляются (`reloadAccounts(true)`).
Скрепка и вложения: причина расхождения — `has_attachments` считался как `!attachments.is_empty()` и включал inline-CID картинки, которые `MessageViewer` скрывает из списка файлов. Единая семантика в `adapters/mime.rs::is_regular_attachment(is_inline, content_id)` (`!(is_inline && content_id.is_some())`): обычное вложение (включая RAR, несколько файлов, inline без CID, CID без ссылки из HTML) даёт скрепку и показывается внизу; CID-картинка, реально на которую ссылается HTML (`cid:`), отображается в теле и не считается вложением; text/plain+text/html alternative и подписи `pgp/pkcs7-signature` исключены. `has_attachments` в `sync.rs` и `refresh_parsed_if_stale` = `parsed.has_attachments()`, `is_listed_attachment` в `commands/messages.rs` использует ту же функцию. `SANITIZER_VERSION = 4` (изменено правило классификации inline-CID: нужна ссылка `cid:` из HTML) — старые письма переразбираются при открытии; миграция `0006_attachment_filter.sql` пересчитывает `has_attachments` по таблице `attachments` без удаления данных и добавляет индекс `(account_id, has_attachments, sent_at DESC, id DESC)`.
Фильтр: `MessageFilter` (`all`, `unread`, `read`, `with_attachments`, `without_attachments`) в `adapters/sqlite/messages.rs`, SQL WHERE до keyset-пагинации (`list_page_filtered`), курсор привязан к фильтру (`MessageCursor.filter`, старый курсор без поля = `all`, чужой отклоняется); `list_messages` принимает `filter`. Frontend: `src/lib/messageFilter.ts` (хранение в `localStorage` `rustmail.messageFilter.v1`, `isFilterChange`), select фильтра рядом с сортировкой в `MailListView.svelte`; смена фильтра сбрасывает курсор, выделение и устаревшие ответы, но сохраняется при переключении папок; «С вложениями» использует тот же `has_attachments`, что и скрепка.
Тесты: `mime.rs` — диагностические сценарии (mixed с файлом, related CID, CID без ссылки, inline без CID, RAR, несколько вложений, attachment с CID, битый MIME); `tests/paging.rs` — все фильтры × все сортировки без пропусков/дублей, раздел «с/без вложений», отклонение чужого курсора, изоляция папок; `tests/sync.rs` — архивация одного и нескольких писем; `tests/messagePaging.test.ts` — видимость кнопки архива по ролям папок, отсутствие архивной папки, фильтр и сброс курсора. Проверки 17.12.2026: `cargo fmt --all -- --check`, `cargo check --workspace --offline`, `cargo test --workspace --offline` (все зелёные), `cargo clippy --workspace --all-targets --offline -- -D warnings`, `npm run check`, `npm run build`, `node --test --test-isolation=none tests/*.test.ts` (30/30) — зелёные. Вручную на Windows 10 с Mail.ru проверить: наличие кнопки «В архив» в шапке письма и в панели выбранных, отсутствие в корзине/спаме/архиве, работу MOVE в архив, скрепку на реальных письмах после открытия (переразбор v4), фильтр «С вложениями» совместно с сортировкой и догрузкой.

Что изменилось в 0.19: **заключительный аудит архива, MIME и повторного разбора.**
Архив: кнопка «В архив» — в панели выбранных писем (`src/App.svelte`), видна при наличии папки с ролью `archive`; одно письмо — `move_messages(ids)`, несколько/вся папка — `move_mailbox_messages` (IMAP `MOVE` пакетами); роль `archive` берётся из special-use атрибута `\Archive` `LIST` (регистр не важен); если папки нет — кнопка скрыта, ядро возвращает `NotFound` без изменения меток. Повторная синхронизация после MOVE: `sync_mailbox` узнаёт перемещённое письмо по SHA-256 сырого блоба (`MessageRepo::find_by_blob_sha`) и при единственной метке этой папки обновляет UID/UIDVALIDITY/флаги (`update_remote_location`) вместо создания дубликата.
MIME (`adapters/mime.rs`): роли mail-parser 1.0.6 — `Attachment` (обычные вложения), `MediaBody` (медиа тела, в т.ч. inline cid), `Dropped` (части без роли); берутся Attachment/MediaBody и Dropped без Text/Html; `TextBody`/`HtmlBody`/`CopiedBody`/контейнеры исключены; подписи `application/pgp-signature`, `application/pkcs7-signature`, `application/x-pkcs7-signature` исключены; inline = `Content-Disposition: inline`/MediaBody + `Content-ID`, в списке файлов скрывается (`is_listed_attachment`), `cid:` разрешается через `inline_cid_images`.
Повторный разбор: `SANITIZER_VERSION = 3` сравнивается с `messages.sanitizer_version` в `refresh_parsed_if_stale` при открытии письма и в синхронизации; вложения заменяются транзакционно (`replace_attachments`), блобы контент-адресные (те же файлы, GC удаляет только неиспользуемые), `set_parse_state` обновляет версию и `has_attachments` (ранее скрепка не обновлялась при повторном разборе — исправлено).
Тесты добавлены: `related_cid_image_is_inline_not_regular_and_attachment_image_stays_regular`, `smime_and_pgp_signature_parts_are_not_attachments`, расширен тест архива (метки, счётчики, ресинк без дублей), `move_to_archive_without_archive_folder_fails_and_keeps_labels`, проверка `set_parse_state` в `tests/repositories.rs`. Проверки 17.12.2026: fmt, `cargo test --workspace --offline`, clippy `-D warnings`, `npm run check`, `npm run build`, `node --test --test-isolation=none tests/*.test.ts` — зелёные. Вручную на Windows 10 с Mail.ru не проверялось: реальный IMAP MOVE в архив, поведение special-use у Mail.ru, скрепка/вложения на живых письмах.

Что изменилось в 0.18: **завершение корзины, архива и вложений (Этап 6 не начинался).**
Вложения: причина потери — классификатор mail-parser 1.0.6 не включает в `attachments()` inline-медиа
(`PartRole::MediaBody`) и отброшенные части (`PartRole::Dropped`), например inline-картинку без имени
файла с `Content-ID` в `multipart/mixed` при наличии text и html. `adapters/mime.rs` теперь собирает
части ролей `Attachment | MediaBody | Dropped` через `message.parts()`; `SANITIZER_VERSION = 3` —
`refresh_parsed_if_stale` переразбирает ранее сохранённые письма и досоздаёт вложения в BlobStore.
Корзина: `RestoreOutcome::map_origins` использует `origin_map` — `RestoreResult.restored:
Vec<RestoredMessage { message_id, mailbox_id, fell_back_to_inbox }>`, в карту попадают только
подтверждённые сервером письма; `move_messages` теперь добавляет локальную метку целевой папки
(письмо сразу видно в корзине/архиве без ресинка) и пересчитывает счётчики обеих папок.
IPC `restore_from_trash`, `delete_forever` (`commands/messages.rs`, `lib.rs`); frontend
`api.ts` (`restoreFromTrash`, `deleteForever`), `types.ts` (`RestoredMessage`, `RestoreResult`),
`App.svelte` — в папке с ролью `trash` кнопки «Восстановить» и «Удалить навсегда» с подтверждением
(`role="alertdialog"`), сообщение о письмах, вернувшихся во «Входящие»; выбор «вся папка» в корзине
скрыт — операции идут по загруженным id. Архив использует роль `archive` из IMAP special-use.
Тесты: `mime.rs` +2 (`dropped_inline_cid_image_without_filename_is_kept`,
`plain_and_html_bodies_are_not_reported_as_attachments`), `tests/sync.rs` +4
(`restore_from_trash_returns_messages_to_original_folder`,
`restore_from_trash_falls_back_to_inbox_when_origin_unknown`,
`delete_forever_expunges_on_server_and_removes_locally`,
`delete_forever_server_error_keeps_messages`). Проверки 17.12.2026: `cargo fmt --all -- --check`,
`cargo test --workspace --offline`, `cargo clippy --workspace --all-targets --offline -- -D warnings`,
`npm run check`, `npm run build`, `node --test --test-isolation=none tests/*.test.ts` — зелёные.
Не проверено вручную на Windows 10 с реальным IMAP: восстановление/удаление навсегда на Mail.ru,
вложения в реальных письмах после ресинка, UI корзины в живом окне.

Что изменилось в 0.17: **пагинация списка писем, сортировка в SQLite и сверка флагов при синхронизации (Этап 6 не начинался).**
Причина расхождения «241 непрочитанное, а в списке все прочитаны»: `list_messages` жёстко
отдавал первые 200 писем (`ORDER BY sent_at DESC, id DESC LIMIT 200`), а фронтенд не запрашивал
следующую порцию. По локальной БД пользователя в «Рассылки» 549 писем, 241 непрочитанное, все 241 —
за пределами первых 200; UID уникальны, счётчик `count_by_mailbox` совпадал с флагами.
Ядро: `adapters/sqlite/messages.rs` — `MessageSort` (`newest`, `oldest`, `unread_first`,
`read_first`, `sender_az`, `subject_az`; «новые» = «дата новые→старые», «старые» = «дата
старые→новые», дублей нет) и курсорная keyset-пагинация `MessageRepo::list_page(mailbox_id,
sort, cursor, limit)` → `(records, has_more)`; условие курсора повторяет ключи `ORDER BY`,
отсутствующая дата (`sent_at <= 0`) всегда в конце, при равных значениях — `sent_at`, `id`.
Текстовая сортировка без учёта регистра (кириллица и латиница) через SQLite-коллацию
`RUSTMAIL_TEXT`, зарегистрированную в `db.rs`. Курсор `MessageCursor` — JSON, привязан к
сортировке: чужой курсор отклоняется. `ports/imap.rs` + `adapters/imap/{proto,mod}.rs` —
`ImapFetch::fetch_flags` (`UID FETCH 1:* (UID FLAGS)` без тел); `services/sync.rs` при явной
синхронизации обновляет флаги уже сохранённых писем (`list_for_flag_sync` + `update_flags_bulk`),
`SyncSummary.flags_updated`; ошибка сверки не срывает приём новых писем. IPC `list_messages`
принимает `sort`, `cursor`, `limit` и возвращает `MessagePage { messages, next_cursor }`.
Frontend: `messageSort.ts` (6 вариантов, хранение по папкам в `localStorage` под ключом
`rustmail.messageSort.v1`), `messagePaging.ts` (`appendPage` с дедупликацией по id,
`canLoadMore`, `isStaleResponse`), `App.svelte` (`nextCursor`, `loadingMore`, номер запроса
`listSeq` отбрасывает устаревшие ответы, смена сортировки/папки сбрасывает курсор и выделение,
догрузка следующей страницы), `MailListView.svelte` (компактный выбор сортировки над списком,
догрузка при прокрутке и кнопка «Загрузить ещё», сброс прокрутки при смене папки/сортировки),
`api.ts`/`types.ts`/`i18n.ts`. Тесты: Rust `tests/paging.rs` 6 (папка 460 писем, все 6 сортировок
без дублей/пропусков, непрочитанные за первой страницей, равные даты, отсутствующая дата,
русские/английские отправители и темы, новые письма после синхронизации, чужой курсор),
`tests/sync.rs` +1 (`sync_refreshes_flags_of_existing_messages`); frontend `tests/messageSort.test.ts`
5, `tests/messagePaging.test.ts` 4. Проверки 17.12.2026: `cargo fmt --all -- --check`,
`cargo check --workspace --offline`, `cargo test --workspace --offline`, `cargo clippy
--workspace --all-targets --offline -- -D warnings`, `npm run check`, `npm run build`,
`node --test --test-isolation=none tests/*.test.ts` — зелёные. Архитектурные контракты:
`list_messages` теперь возвращает страницу с курсором и принимает сортировку (см.
`docs/architecture.md` — обновлять не потребовалось, порты/слои не менялись). Не проверено
вручную на Windows 10 с Mail.ru: догрузка 549 писем, сортировки на живом сервере, сверка флагов
после чтения письма в другом клиенте.

Что изменилось в 0.16: **исправляющий этап по итогам ручного запуска на Windows 10 / Mail.ru (2 проблемы, Этап 6 не начинался).**
Предупреждения `html5ever::tree_builder: foster parenting not implemented`: аудит показал, что
они идут из `html5ever 0.40.1` (`tree_builder/mod.rs`, `foster_parent_in_body`) при разборе
почтовой разметки с посторонними элементами прямо внутри `table`/`tbody`/`tr` — foster parenting
в библиотеке реализован (`TableFosterParenting`), а `warn!` в этой ветке оставлен без условия;
это шум библиотеки, а не ошибка RustMail. Код не менялся, санитизация не ослаблялась; добавлен
тест `sanitize_html_keeps_foster_parented_table_content_and_strips_active_markup` (таблица с
посторонними `div`/`span`/`script`/`onclick`/`onerror`/`javascript:` — контент и таблица
сохраняются, активная разметка срезается). Счётчик непрочитанных (вторая проблема): `SyncService`
менял флаги писем (`mark_seen`, `mark_messages_seen`, `move_messages`), но не пересчитывал
`mailboxes.unread_count` — его обновлял только `finish_sync`, а `list_accounts` отдаёт именно
эту колонку, поэтому бейдж папки оставался прежним до ручного обновления. Добавлен
`SyncService::refresh_mailbox_counts` (пересчёт `count_by_mailbox` → `update_counts`), вызывается
после успешного изменения флагов при `processed > 0` — частичная ошибка сохраняет фактическое
число непрочитанных, ошибка сервера — прежнее. Фронтенд уже перечитывал папки
(`runBulk` → `reloadAccounts(true)`), теперь получает свежие счётчики; родительские группы
не агрегируют счётчики (у виртуальных узлов бейджа нет), каждый узел показывает свой
`unreadCount`. Тесты: Rust 147 (`rustmail-core` lib 57, интеграционные 60: sync 21, остальные
без изменений; `rustmail-app` 30), node-тесты 16. Проверки 17.12.2026: `cargo fmt --all -- --check`,
`cargo check --workspace --offline`, `cargo test --workspace --offline`,
`cargo clippy --workspace --all-targets --offline -- -D warnings`, `npm run check`,
`npm run build`, `node --test --test-isolation=none tests/*.test.ts` — зелёные. Не проверено
вручную на Windows 10 / Mail.ru: исчезновение счётчика после «Отметить все прочитанными» и
выборочной отметки на живом IMAP; предупреждения html5ever в логе останутся (ограничение
библиотеки). Этап 6 не начинался.

Что изменилось в 0.15: **исправления по итогам ручного запуска на Windows 10 / Mail.ru (4 проблемы, Этап 6 не начинался).**
Внешние изображения (проблема 1): две причины в существующем коде — (а) `services/images.rs`
`substitute_loaded_images` искала кавычку сразу после префикса маркера, а не значение `src=`
целиком, поэтому загруженные `data:`-URI никогда не подставлялись в HTML; (б) `ammonia` по
умолчанию не пропускает схемы `data:`/`cid:` и снимала `src` до `attribute_filter` — как при
первой санитизации (`cid:`-картинки), так и при повторной после загрузки (`data:image/*`).
Теперь `sanitize_html` разрешает схемы `data`/`cid`, но фильтр пропускает их только в `img src`
(`data:image/*` кроме SVG, маркер `BLOCKED_IMAGE_PREFIX`, `cid:`), а в ссылках/прочих атрибутах
отбрасывает. `SANITIZER_VERSION = 2`; `message_body`/`load_remote_images` (`refresh_parsed_if_stale`)
переразбирают старое письмо из EML-блоба, если `sanitizer_version < 2`, обновляя HTML и
классификацию вложений без повторного синка. Вложения (проблема 2): `part.is_inline()` в
`mail-parser` true и для обычного вложения-картинки с Content-ID, поэтому `is_inline` теперь
только `part.is_inline() && content_id.is_some()` (без `|| image + content_id`); запасное имя
всегда «Вложение N»; в списке скрываются только встроенные CID-картинки, обычные вложения
(включая картинки с Content-Disposition: attachment и Content-ID, PDF, DOCX, ZIP) видны в обоих
режимах HTML/Text. Выбор всей папки (проблема 3): IPC `count_messages` (реальное число писем
папки из SQLite), `move_mailbox_messages` (серверная выборка всей папки, порции по 100 UID),
`mark_mailbox_seen` теперь передаёт все письма папки с UID (`requested` = размер папки),
`mark_messages_seen`/`move_messages` дедуплицируют id и UID; UI: «Выбрать все» выбирает
загруженные, кнопка «Выбрать все N писем в папке» включает серверный режим `selectAllFolder`,
числа берутся из `count_messages`, выделение и режим сбрасываются при обновлении/смене папки.
Статистика (проблема 4): строка списка `app.listStats` отдельно показывает «в папке /
загружено в список / выбрано / непрочитанных», итог массовой операции подписан по действию
(«Отмечено прочитанными: X из Y», «Перемещено: X из Y», «Все выбранные письма уже прочитаны»).
Тесты: Rust 145 (`rustmail-core` lib 56, интеграционные 59: accounts 10, blobstore 5, imap 4,
maintenance 7, repositories 7, search 6, sync 20; `rustmail-app` 30), frontend node-тесты 16
(`tests/selection.test.ts`). Проверки 17.12.2026: `cargo fmt --all -- --check`,
`cargo check --workspace --offline`, `cargo test --workspace --offline`,
`cargo clippy --workspace --all-targets --offline -- -D warnings`, `npm run check`,
`npm run build` — зелёные; `node --test tests/*.test.ts` в песочнице агента падает с `spawn EPERM`,
проходит с `--test-isolation=none` (16/16). Не проверено вручную на Windows 10 / Mail.ru:
загрузка внешних картинок с реального сервера, CID и вложения на живом письме, массовые
операции всей папки на живом IMAP. Этап 6 не начинался.

Что изменилось в 0.14: **исправления по итогам ручного запуска Этапа 5 (части 1–6 брифа от 16.12.2026).**
Язык интерфейса (часть 1): `src/lib/i18n.ts` — единый каталог строк (русский по умолчанию,
`t(key, params)`), `App.svelte`, `AccountManager`, `MailListView`, `MessageViewer`,
`MessageFrame`, `LinkSpike` больше не содержат захардкоженных подписей; оригинальные имена
папок, темы и адреса не переводятся. Приветственный экран без папок показывает
`app.noFoldersTitle`/`app.noFoldersBody`, а не «В этой папке нет писем». Имена вложений
(часть 2): `adapters/mime.rs` — `sanitize_attachment_filename_kind` даёт запасное имя
«Вложение N» для файлов и «Изображение N» для встроенных картинок (0-based `index` → N+1),
декодирует RFC 2047/2231 через `mail-parser`. Внешние и CID-изображения (часть 3):
`sanitize_html` заменяет внешние `http(s)` `img src` на инертный `data:application/x-rustmail-blocked,<hex>`
(URL сохранён, сеть не запрашивается), `cid:`/`data:` остаются; `message_body` подставляет
встроенные изображения с Content-ID как `data:`-URI из BlobStore (IPC `load_remote_images`
делает то же после загрузки внешних). `services/images.rs`: `load_remote_images` вызывается
только по кнопке «Загрузить изображения», идёт в `spawn_blocking` через ручной HTTP/1.1 на
`rustls`/`webpki-roots` (без новых зависимостей), URL — только `http`/`https`, без учётных
данных, только публичные адреса (SSRF-проверка IP-литералов, `localhost`/`.local`/`.internal`
и всех адресов из DNS перед подключением), редиректы (до 3) перепроверяются, размер ≤ 5 МБ,
до 20 картинок на письмо, таймаут 10 с, только `image/*` без SVG; ошибки отдельных картинок
не отменяют остальные. Массовые действия (часть 4): `SyncService::mark_messages_seen`
(порции по 100 UID, `UID STORE +FLAGS (\Seen)`, локальные флаги — только после подтверждения
сервера), `mark_mailbox_seen`, `move_messages` (только `archive`/`trash`, `UID MOVE`, метка
исходной папки снимается только после успеха; безвозвратного удаления нет), IPC
`mark_messages_seen`/`mark_mailbox_seen`/`move_messages`, `ImapFetch::mark_seen_many`/
`move_messages`; UI — чекбоксы, «Отметить прочитанными», «В архив», «Удалить» (в корзину),
выделение сбрасывается при смене папки/аккаунта и после операции. Большие литералы (часть 5):
`adapters/imap/proto.rs` — `MAX_MESSAGE_BYTES = 32 МиБ`; литерал больше лимита вычитывается
и отбрасывается порциями (`drain_bytes`), остальные письма пачки не теряются, в
`FetchOutcome.failures` попадает `FetchFailure { uid, reason }`; `uid_fetch` читает литерал
частями, `sync.rs` не сохраняет UID из `failures` даже при наличии в `messages`, не двигает
`last_uid` за минимальный неудачный UID и повторяет его на следующем синке без дублей.
Тесты: Rust 135 (`rustmail-core` lib 52, интеграционные 55: accounts 10, blobstore 5, imap 4,
maintenance 7, repositories 7, search 6, sync 16; `rustmail-app` 28), frontend node-тесты 12.
Проверки 17.12.2026: `cargo fmt --all -- --check`, `cargo check --workspace --offline`,
`cargo test --workspace --offline`, `cargo clippy --workspace --all-targets --offline -- -D warnings`,
`npm run check`, `npm run build` — зелёные. Не проверено вручную на Windows 10: загрузка внешних
картинок с реального сервера, массовые действия на живом IMAP, окно приложения (WebView2 в
среде агента недоступен). Этап 6 не начинался.

Что изменилось в 0.13: **стабилизационный этап после Этапа 5 (8 проблем ручного запуска на Windows 10).**
Курсор IMAP (проблема 6): миграция `0004_mailbox_cursor.sql` добавляет `mailboxes.last_uid`
(последний успешно обработанный UID) и отделяет его от `uid_next` (значение UIDNEXT из SELECT);
CHECK `(uid_next IS NULL AND last_uid IS NULL) OR uid_validity IS NOT NULL`, `uid_next > 0`,
`last_uid >= 0`; существующие данные переносятся (`last_uid = max(старый uid_next, max(remote_uid))`).
`services/sync.rs` пишет курсор только после успешной обработки писем, пустая папка и
отсутствующий UIDNEXT не дают ложного курсора. Синхронизация всех папок: `SyncService::sync_account`
обходит папки последовательно, ошибка папки не прерывает остальные, возвращает сводку
`AccountSyncSummary`; IPC `sync_account` с событиями прогресса и защитой от повторного запуска
(`acquire_sync_lock`). Флаг `\Seen`: `ImapFetch::mark_seen` — `UID STORE <uid> +FLAGS (\Seen)`
по UID (не по sequence number), `mark_message_seen` обновляет локальную БД только после успеха
сервера; при ошибке письмо остаётся непрочитанным. Вложения: `mime.rs` декодирует имя через
`mail-parser` (encoded-word, RFC 2231 `filename*`), `sanitize_attachment_filename` с запасным
«Вложение N»; IPC `save_attachment` (`commands/save_dialog.rs`) с нативным `GetSaveFileNameW`
(без новых зависимостей), проверкой SHA-256/размера через BlobStore, `sanitize_suggested_name`
(без каталогов, запрещённых символов и зарезервированных имён). Ссылки в тексте: IPC
`text_segments` (`commands/link.rs`) безопасно разбивает текст на фрагменты и URL (только
http/https/mailto, проверка через тот же `SafeLink`, без HTML-вставки), `MessageViewer`
рендерит их кнопками и проводит через существующее подтверждение `open_link`. Иерархия папок:
`folderTree.ts` строит дерево по `delimiter` из LIST (не по жёсткому `/`), special-use роли,
сворачивание/разворачивание, плоские имена без фиктивного дерева; `App.svelte` применяет
дерево и сохраняет `remote_key` для IMAP. Колонки: `columnLayout.ts` — перетаскиваемые
разделители, мин/макс, клампинг при resize, сохранение в `localStorage`, сброс. HTML/Text
(проблема 7): `frameSizing.ts` + `MessageFrame.svelte` — защита от петли высоты, отмена
устаревших измерений/колбэков по поколению документа, корректная очистка iframe/обработчиков.
Тесты: Rust 123 (unit 76 + интеграционные 47), frontend `node --test --test-isolation=none
tests/*.test.ts` 12 (columnLayout, folderTree, frameSizing). Проверки 16.12.2026: `cargo fmt
--all -- --check`, `cargo check --workspace --offline`, `cargo test --workspace --offline`,
`cargo clippy --workspace --all-targets --offline -- -D warnings`, `npm run check`, `npm run
build` — зелёные. Не проверено вручную на Windows 10: живой IMAP-сервер, диалог сохранения
вложения, drag-колонки и переключение HTML/Text в реальном WebView2. Этап 6 не начинался.

Что изменилось в 0.12: **Этап 5 (получение и отображение реальных писем) выполнен.**
Ядро: `ports/imap.rs` дополнен портами `ImapFetch`/`FetchRequest`/`FetchOutcome`/`FetchedMessage`/
`SelectedMailbox`; `adapters/imap/proto.rs` — `SELECT` (UIDVALIDITY/UIDNEXT/EXISTS) и
`UID FETCH <range> (UID FLAGS BODY.PEEK[])` с чтением литералов, пропуском обрезанных ответов
(частичное получение) и `adapters/imap/mod.rs` — реализация `ImapFetch` (TLS/STARTTLS,
проверка сертификата, инкрементальный диапазон `last_uid+1:*`, полный `1:*` при первичной
синхронизации или смене UIDVALIDITY). `adapters/mime.rs` — MIME-разбор `mail-parser`:
заголовки/адреса/даты, HTML-часть через `ammonia` (разрешённый набор тегов, `rel="noopener
noreferrer nofollow"`, запрет скриптов/обработчиков событий и удалённых `img src`, `cid:`/`data:`
остаются; флаг `has_remote_content`), текст через `html2text` при отсутствии plain-части,
сниппет, вложения через `decoded()`, `SANITIZER_VERSION = 1`. `services/sync.rs` —
`SyncService::sync_mailbox`: секрет из `SecretStore`, FETCH, дедупликация по
`(account_id, uid_validity, remote_uid)`, сырое письмо и каждое вложение в BlobStore (SHA-256,
дедупликация), метаданные/тело/метки/вложения в SQLite, очистка писем папки при смене
UIDVALIDITY, курсор папки и счётчики; сводка `SyncSummary`. Миграция
`0003_attachment_blob.sql` добавляет `attachments.blob_sha256` (ссылка на `blobs`, индекс) —
без неё схема не связывала вложение с блобом. Приложение: `commands/messages.rs` — IPC
`list_messages`, `sync_mailbox`, `message_body` (реальный просмотр: HTML-документ с CSP через
`frame_document`, текст, вложения, адреса); `setup.rs` создаёт `ImapFetch`. Frontend:
`App.svelte` переключён с демо-снимка на реальные аккаунты/папки/письма с кнопкой «Получить
письма», состояниями загрузки/пустого списка/ошибок; `MessageViewer` показывает
`AttachmentView` (имя, MIME, размер) и переключатель HTML/Text; `api.ts`/`types.ts`
расширены. Зависимости: `ammonia 4.2.6`, `html2text 0.17.4`, `mail-parser 1.0.6`
(используются по назначению); офлайн-кэш перенесён в стандартный `index.crates.io`-каталог,
поэтому `cargo check --workspace --offline` без флагов зеркала работает. Тесты: +unit MIME 2,
+unit протокола SELECT/FETCH 3, +unit sync 2, +интеграционные `tests/sync.rs` 2 (идемпотентность,
вложения в BlobStore, смена UIDVALIDITY, без публичных серверов). Ограничение: открытие/
сохранение вложений на диск не реализовано — в приложении нет `tauri-plugin-dialog`/`opener`;
вложения отображаются списком с метаданными. Не проверено вручную: живой IMAP-сервер и
визуальный рендер UI (браузерный инструмент/WebView2 в песочнице недоступны, §8). Этап 6 не
начинался.

Что изменилось в 0.11: **Этап 4 (IMAP-подключение и аккаунты) выполнен.** Ядро: порты
`ImapProbe`, `SecretStore`, `ImapEndpoint`/`ImapCredentials`/`RemoteMailbox` (`ports/imap.rs`,
`ports/secrets.rs`); IMAP-адаптер `adapters/imap/` на `async-imap` + `rustls`/`webpki-roots`:
только TLS (`tls`, `starttls`), проверка сертификата не отключается, незашифрованный режим
отсутствует, STARTTLS без поддержки сервером — `CoreError::Tls` до `LOGIN`, логин/пароль не
логируются (`Debug` редактирован как `<redacted>`); протокол `proto.rs` (приветствие,
`CAPABILITY`, `STARTTLS`, `LOGIN`, `LIST` с литералами и modified UTF-7, `LOGOUT`, разбор
special-use `\Sent \Drafts \Trash \Junk \Archive \All \Inbox`, дедупликация по `remote_key`);
`adapters/secrets.rs`: `WindowsSecretStore` (Windows Credential Manager, generic credential,
`rustmail:<account_id>`, UTF-8 blob ≤2560 байт) и `MemorySecretStore`; миграция
`0002_mailbox_role_all.sql` расширяет CHECK роли папки до `'all'`; `MailboxRepo::upsert`;
`services/accounts.rs`: `AccountService` — валидация, `verify`, `add_account` (probe → проверка
дубликата email → секрет → аккаунт+папки, при ошибке сохранения откат аккаунта и секрета),
`list_accounts`, `refresh_mailboxes`, `delete_account` (каскад БД, затем удаление секрета).
Приложение: `commands/accounts.rs` — IPC `list_accounts`, `verify_imap_account`,
`add_imap_account`, `refresh_account_mailboxes`, `delete_account`; `setup.rs` создаёт
`ImapClient` и `WindowsSecretStore`; безопасные коды ошибок `not_found`, `secret_error`,
`connection_error`, `tls_error`, `auth_error`, `protocol_error`. Frontend: модальная панель
`AccountManager.svelte` (кнопка «Аккаунты» в topbar `App.svelte`): список аккаунтов с папками,
форма добавления с проверкой подключения, обновление папок, удаление с подтверждением; пароль
не возвращается из Rust и очищается после успешного добавления. Новые зависимости: `async-trait`,
`rustls`, `webpki-roots`, `tokio` (фичи `rt`,`sync`,`time`), `uuid`, `windows-sys` (только
Windows); `Cargo.lock` перерезолвлен под офлайн-кэш. Тестов 100 (было 67): +10 `tests/accounts.rs`,
+4 `tests/imap.rs`, unit-тесты парсеров/UTF-7/редактирования пароля. Проверки 16.12.2026:
`cargo fmt --all -- --check`, `cargo test --workspace --offline` (100 ok), `cargo clippy
--workspace --all-targets --offline -- -D warnings`, `cargo check --workspace --offline`,
`npm run check` (0/0), `npm run build` — зелёные. Не проверено вручную: живой TLS-успех против
реального IMAP-сервера (автотесты покрывают отказ соединения, TLS и авторизации на локальных
серверах) и визуальный рендер UI (браузерный инструмент недоступен, WebView2 в песочнице
падает, §8). Этап 5 не начинался.

Что изменилось в 0.10: **исправлен сбой реального запуска `cargo tauri dev` на Windows 10 —
`SQLITE_CANTOPEN (14)`.** Первопричина двойная в `rustmail-core/src/db.rs`: (1) родительский
каталог базы (`%APPDATA%\app.rustmail.desktop` — Tauri `app_data_dir` по identifier
`app.rustmail.desktop`) не создавался до подключения, а SQLite создаёт файл, но не каталоги;
(2) URL `sqlite://C:/Users/...` при разборе крейтом `url` терял `C:` как host, поэтому даже с
каталогом файл открывался бы не там (на тестах это было незаметно: temp-каталоги живут на `C:`).
Исправление: `open_pool`/`open_and_migrate` принимают `&Path`, создают родительские каталоги
(`create_dir_all`, ошибка → `CoreError::Storage`) и подключаются через штатный
`SqliteConnectOptions::new().filename(path)` без ручной сборки URL; `sqlite_url` удалён,
`setup.rs` передаёт путь напрямую. Точность: BlobStore фактически лежит в
`%APPDATA%\app.rustmail.desktop\blobs\`, а не `%APPDATA%/RustMail/`, как было написано в 0.9.
Проверки 16.12.2026: `cargo fmt --all -- --check`, `cargo test --workspace --offline` (67 ok,
включая новый тест `open_pool_creates_missing_parent_directories`), `cargo clippy
--workspace --all-targets --offline -- -D warnings`, `cargo check --workspace --offline`,
`npm run check` (0/0), `npm run build` — все зелёные. Живой запуск с окном в среде агента по-
прежнему недоступен (ограничение песочницы WebView2, §8) — подтвердить на машине пользователя.

Что изменилось в 0.9: **Этап 3 (локальная база данных и хранилище) выполнен.** Миграция
`0001_init.sql` (SQLx, встроена в бинарник, применяется в `setup` до показа интерфейса; ошибка
миграции останавливает запуск) создаёт таблицы `accounts`, `mailboxes`, `blobs`, `messages`,
`message_labels`, `message_bodies`, `attachments`, `message_search` (внешняя content-таблица),
`messages_fts` (FTS5, `unicode61 remove_diacritics 2`, `prefix '2 4'`), `outbox`,
`outbox_attempts`, `drafts`, `settings` — по DDL `docs/architecture.md` §9. Репозитории в
`rustmail-core/src/adapters/sqlite/` (accounts/mailboxes/messages/blobs + `search.rs`): все
запросы параметризованы, связанные изменения — в транзакциях, ошибки SQLx преобразуются в
`CoreError` (`Database`/`Migration`/`Storage`/`BlobCorrupted`/`Integrity`/`InvalidSha256`);
SQLx-типы за пределы инфраструктурного слоя не выходят. FTS5: письмо индексируется при
создании/обновлении/удалении (триггеры + синхронные правки `message_search` в тех же
транзакциях), пользовательский ввод безопасно превращается в quoted-термины
(`build_fts_query`), ранжирование — `bm25(messages_fts)`. `BlobStore` (`adapters/files/
blobstore.rs`): `%APPDATA%/RustMail/blobs/<aa>/<sha256>` — единое content-addressed хранилище
профиля; запись потоковая с подсчётом SHA-256 во временный `.part`-файл, `sync_all` и
атомарный rename; корректный существующий блоб не перезаписывается, повреждённый (другой
размер) — заменяется; чтение проверяет хэш. GC/восстановление (`services/maintenance.rs`):
`.part` старше часа, сироты (без ссылок из `messages` и `outbox`) — окно защиты 24 ч; файл без
строки в `blobs` живёт те же 24 ч; удаление файла и строки — в одной транзакции; при старте
GC выполняется в фоновой задаче Tokio, повторный запуск безопасен. Новые зависимости: `sha2`
(была в lockfile), фича `migrate` у sqlx. Тестов теперь 67 (`rustmail-core` 46: домен, миграции,
репозитории, FTS5, BlobStore, GC; `rustmail-app` 21), 0 падений. UI, Tauri-IPC для новых
слоёв, MIME и санитизация на этом этапе не менялись; Этап 4 не начинался.

Что изменилось в 0.8: **подэтап 2.2.5 выполнен, этап 2.2 завершён** (фактическая
последовательность сохранена: 2.2.4 по реализации был закрыт вместе с `MessageViewer` раньше, 2.2.3
дополнен автовысотой 16.12.2026). `MessageViewer.svelte`: переключатель HTML/Текст переведён с
неполной ARIA-модели `tab` на группу кнопок `role="group"` + `aria-pressed` (нативная клавиатура
Tab/Enter/Space, без перехвата клавиш); добавлены видимый `:focus-visible`, состояния hover/active,
`role="status"`/`role="alert"`/`aria-busy` у загрузки, `not_found` и ошибки IPC; заголовок, адреса,
вложения, текст письма и уведомления получили `overflow-wrap: anywhere`/`min-width: 0`, адреса
переносятся вместо обрезки, `.body` ограничивает горизонтальное переполнение. `MessageFrame.svelte`:
добавлен видимый `iframe:focus-visible`; sandbox, CSP, перехват ссылок, auto-height и fallback не
менялись. `LinkSpike`, Rust, IPC-контракты, `tauri.conf.json` и тип `MessageViewer` не менялись.
Проверки 16.12.2026: `cargo fmt --all -- --check`, `cargo test --workspace --offline` (37 тестов:
16 + 21, 0 падений), `cargo clippy --workspace --all-targets --offline -- -D warnings`, `npm run check`
(0 ошибок/предупреждений), `npm run build` — все зелёные. Визуальная проверка в WebView2 (Windows 10)
и на Windows 11 не выполнялась — браузерный инструмент/preview в этой сессии недоступен; остаётся
подтвердить вручную на Windows 10 и Windows 11.

Что изменилось в 0.7: **подэтап 2.2.3 дополнен автоматической высотой iframe** — `MessageFrame.svelte`
теперь после загрузки документа измеряет высоту содержимого и ведёт её через `ResizeObserver`
(documentElement + body), выставляя iframe явную высоту (не меньше 200 px). Внутренняя прокрутка
iframe в авто-режиме отключена (`scrolling="no"`), длинное письмо прокручивается в контейнере
`.frame` (`overflow-y: auto`). При недоступности `ResizeObserver` или ошибке измерения — резервный
режим: прежняя CSS-высота (`flex: 1`, `min-height: 200px`) и внутренняя прокрутка. Наблюдатель и
отложенное измерение (`requestAnimationFrame`) освобождаются в `detach()` (пересоздание и
уничтожение), высота сбрасывается до `null`; отчёт старого документа после пересоздания
отбрасывается проверкой принадлежности документа. `MessageViewer.svelte`, `MessageFrame`-контракт,
sandbox, CSP и обработчики ссылок не менялись. Проверки: `npm run check` (0 ошибок/предупреждений),
`npm run build`, `cargo test -p rustmail-core --lib` (16 ok), `cargo test -p rustmail-app --lib`
(21 ok) — зелёные; визуальная проверка в браузере/WebView2 в этой сессии не выполнялась
(браузерный инструмент недоступен).

Что изменилось в 0.6: **подэтап 2.2.3 (просмотрщик письма) выполнен** — `MessageViewer.svelte`
переписан: тело письма запрашивается командой `message_body` по выбранному id (с устареванием
ответов по счётчику запросов), HTML показывается только через `MessageFrame` (второго iframe
нет, фронтенд HTML не собирает), есть переключатель HTML/текст при наличии обеих версий и список
вложений (только имена — демо-заглушка). Состояния: ожидание выбора, загрузка, письмо, не найдено
(`not_found`), ошибка IPC, письмо без HTML, без текста, без вложений. Проверки: `npm run check`,
`npm run build`, `cargo test --workspace --offline` — зелёные; визуальный рендер в этой сессии
не проверялся (браузерный инструмент недоступен).

Что изменилось в 0.5: **подэтап 2.2.1 (контракт Rust для просмотра письма) выполнен** — HTML-документ
собирает единственная функция `commands/html.rs::frame_document`, CSP-константа `FRAME_CSP` живёт
там же и вставляется в `<head>` каждого документа; добавлена команда `message_body(id)` и контракт
`MessageBodyView`; фикстура спайка 2.1 переведена на тот же сборщик. По итогам аудита: `html`
сериализуется только когда он есть, снимок списка документ не несёт; инертный `meta refresh`
убран из фикстуры. Целевая CSP в `docs/architecture.md` §12 п. 2 шире кодовой `FRAME_CSP`
(нет `cid`-хоста) — расхождение существовало до 2.2.1 и относится к Этапу 5. Решения не менялись,
санитизация по-прежнему Этап 5.

Что изменилось в 0.4: **подэтап 2.1 (спайк перехвата ссылок) выполнен** — критерии проверены
пользователем на Windows 10; Windows 11 не проверен. Зафиксировано временное отклонение от
`tauri-plugin-opener`/`tauri-plugin-dialog` в пользу `windows-sys` (`docs/architecture.md` §12 п. 3).

Что изменилось в 0.3: **Этап 1 отмечен завершённым** — каркас собирается, тесты и проверки
зелёные, приложение запущено пользователем на Windows 10: окно открывается, демонстрационный
интерфейс отображается. Проверки разделены на выполненные в окружении разработки и выполненные
пользователем; ограничения и непроверенные моменты перечислены явно. Этап 2 не начат.

Что изменилось в 0.2: выполнен Этап 1 — создан собираемый каркас (Rust-workspace + Tauri 2 +
Svelte 5 SPA), окно и IPC-команды, демонстрационный интерфейс; выполнены сборки и тесты.
Кода почтовых функций по-прежнему нет.

Назначение файла: дать контекст для продолжения работы в новом диалоге без чтения всей
документации. Подробности — по ссылкам, а не здесь.

| Документ | Роль |
|----------|------|
| `RustMail_TZ.md` | техническое задание, источник требований и плана этапов |
| `docs/architecture.md` (v0.4) | архитектура: решения, слои, схема БД, протоколы, риски |
| `docs/PROJECT_STATE.md` | этот файл: где мы находимся |

---

## 1. О проекте

RustMail — desktop-почтовый клиент для Windows 10/11 x64: несколько аккаунтов разных
провайдеров, получение и отправка писем, папки, вложения, поиск, фоновая синхронизация.

Работает полностью локально на машине пользователя и подключается напрямую к почтовым серверам;
**собственный почтовый сервер не создаётся** (`RustMail_TZ.md` §2).

Провайдеры: Gmail, Mail.ru, Outlook/Microsoft 365, произвольный IMAP/SMTP с ручной настройкой.

## 2. Технологии

| Слой | Состав |
|------|--------|
| Backend | Rust, Tokio, Tauri 2.13.1, `sqlx` + SQLite (WAL, FTS5), `serde`, `lettre` (SMTP), `async-imap`, `mail-parser`, `ammonia`, `oauth2` 5.0.0, `keyring` 4.2, `reqwest` + rustls, `tracing`, `thiserror` |
| Frontend | Svelte 5 + TypeScript + Vite (SPA, **без SvelteKit**), `@tauri-apps/api` 2.13 |
| Протоколы | IMAP (IDLE, CONDSTORE), SMTP (+XOAUTH2), Gmail REST, OAuth 2.0 + PKCE, MIME |
| Упаковка | MSI/NSIS на Этапе 9 |

Версии фиксируются точно (без `^`). Полная таблица с назначением каждого крейта и обоснованием
выбора — `docs/architecture.md` §2, сверка версий — §20.

Фактически зафиксировано в каркасе Этапа 1: `tauri` 2.13.1, `tauri-build` 2.8.1, `tokio` 1.54.2
(только dev-зависимость для тестов ядра), `sqlx` 0.9.1 (`runtime-tokio`, `sqlite`), `serde`
1.0.230, `thiserror` 2.0.21, `chrono` 0.4.46, `bitflags` 2.13.2 (feature `serde`),
`tracing` 0.1.44, `tracing-subscriber` 0.3.23, `serde_json` 1.0.157 (dev); frontend: `svelte`
5.61.0, `vite` 8.4.2, `@sveltejs/vite-plugin-svelte` 7.3.3, `svelte-check` 4.8.0,
`@tauri-apps/api` 2.13.0, `@tauri-apps/cli` 2.13.1, `typescript` **6.0.3** вместо 7.0.2
(причина — §8: `svelte-check` 4.8 требует peer `^7.1.0`, а стабильной 7.1 на npm нет).

## 3. Архитектура

Четыре слоя (Presentation / Application / Domain / Infrastructure) и девять модулей, два крейта:
`rustmail-core` (всё, что не зависит от Tauri) и `rustmail-app` (окно, команды, сборка).
Подробно — `docs/architecture.md` §3–§5.

- **Порты:** `MailBackend` (`list_mailboxes`, `changes(scope, cursor, limit)`, `fetch_message`,
  `fetch_meta`, `apply`), `RealtimeSource`, `BlobStore`, `SecretStore`, репозитории.
- **Синхронизация:** один общий `SyncEngine`, не знающий протоколов; адаптеры IMAP и Gmail
  реализуют его порт. Порт описывает задачи синхронизации, а не команды протокола (§6).
- **Курсоры по областям:** Gmail — один `historyId` на аккаунт; IMAP — `UIDVALIDITY`/`UIDNEXT`/
  `MODSEQ` на папку (§7).
- **IMAP и Tokio:** одно соединение = одна задача-актор, команды через канал, IDLE на отдельном
  соединении (§8).
- **Хранение:** SQLite — метаданные и FTS5; тела писем — единое content-addressed хранилище
  `%APPDATA%/RustMail/blobs/<aa>/<sha256>` с таблицей учёта `blobs` (§9, §10).
- **Отправка:** `outbox` с журналом фаз SMTP и состоянием `uncertain`. Письмо собирается в MIME
  один раз и хранится блобом (`outbox.raw_sha256`), повтор отправляет те же байты с тем же
  `Message-ID`; подтверждение различает сервер / найденную копию / решение человека
  (`confirmed_by`); `uncertain` не удаляется и не повторяется автоматически (§14, §14.7).
- **Безопасность:** санитизация `ammonia` при приёме + iframe с CSP без скриптов (§12);
  секреты только в Windows Credential Manager (§13); модель угроз локального хранения (§13.4).

### Что уже есть в коде (Этап 1)

```
RustMail/
├── Cargo.toml                  # [workspace] members = crates/rustmail-core, crates/rustmail-app
├── rust-toolchain.toml         # channel = stable, rustfmt + clippy
├── crates/rustmail-core/       # ядро, зависимостей на Tauri нет
│   └── src/
│       ├── lib.rs              # VERSION, реэкспорт ошибок
│       ├── error.rs            # CoreError: Database | Invalid | Unsupported
│       ├── db.rs               # open_pool: WAL, foreign_keys, busy_timeout (таблиц нет)
│       └── domain/             # account, mailbox, message (+Flags), blob, threading
├── crates/rustmail-app/        # Tauri 2: окно, IPC, логирование
│   ├── Cargo.toml, build.rs, tauri.conf.json
│   ├── capabilities/default.json   # единственное разрешение: core:default
│   ├── gen/schemas/                # сгенерировано сборкой (ACL, схемы capabilities)
│   ├── icons/                      # сгенерированы `cargo tauri icon`
│   └── src/{main.rs, lib.rs, setup.rs, commands/{mod,app,demo,error,html,link,spike}.rs}
├── index.html, vite.config.ts, tsconfig.json, svelte.config.js, package.json
└── src/                        # Svelte SPA
    ├── main.ts, App.svelte, app.css, vite-env.d.ts
    └── lib/{api.ts, types.ts, format.ts, components/{MailListView,MessageViewer}.svelte}
```

Граница «ядро ↔ UI» проходит по Tauri-командам `app_info`, `mailbox_snapshot` и `message_body`
(`crates/rustmail-app/src/commands/`). Ядро про Tauri не знает: `cargo check/test -p
rustmail-core` проходят без него. `domain::threading` реализует правило `thread_key` из §5 и
проверяется юнит-тестами; `db::open_pool` готовит пул SQLite с нужными PRAGMA, но схемы и
миграций пока нет — они принадлежат Этапу 3. Письма в интерфейсе — демонстрационные
(`commands/demo.rs`), помечены в коде и в подвале боковой панели.

### Что уже есть в коде (подэтап 2.1, спайк ссылок)

- `crates/rustmail-app/src/commands/link.rs` — команда `open_link`: `url::Url`, allowlist
  `http`/`https`/`mailto`, отказ управляющим символам, userinfo, пустым и сверхдлинным адресам;
  нативное подтверждение и открытие.
- `crates/rustmail-app/src/commands/spike.rs` — фикстура HTML-письма (разметка приходит из Rust
  через IPC), собирается общим `frame_document`.
- `src/lib/components/MessageFrame.svelte` — единственный владелец iframe: `sandbox="allow-same-origin"`,
  `srcdoc` с полным документом от Rust, attach/detach слушателей, перехват
  `click`/`auxclick`/`contextmenu`/`submit`, backstop навигации, `open_link`, императивный API
  (`inspect`, `readWindowFlag`, `checkHandlers`, `recreate`, `reset`) и отчёты `FrameReport`.
- `src/lib/components/LinkSpike.svelte` — временный диагностический экран: использует `MessageFrame`
  через `bind:api` и `onreport`, собственной iframe-логики не содержит. Ведёт девять диагностических
  критериев, журнал, счётчики и проверки поколений документа (D-1: `handlerCheckGeneration`;
  D-2: очистка `auxclickTimer` с run-guard; D-3: историческая метка `auxclickBackstopRun` до `reload()`;
  D-3a: флаг `auxclickReloadPending`, снимаемый только отчётом `load`).
- Временное отклонение от плагинов — `docs/architecture.md` §12 п. 3.

### Что уже есть в коде (подэтап 2.2.1, контракт просмотра)

- `crates/rustmail-app/src/commands/html.rs` — `FRAME_CSP` (перенесена из `spike.rs` без изменения
  политики) и единственная функция `frame_document(title, body_html)`: ставит `<meta>` с CSP в
  `<head>` каждого документа. Второго сборщика HTML в проекте нет.
- `commands/demo.rs` — `MessageBodyView { id, subject, from, to, sent_at, text, html, attachments }`
  и команда `message_body(id)`: тела для всех пяти демо-писем, неизвестный id → `not_found`.
  HTML есть только у письма 1 (доверенная демо-разметка со ссылкой, без скриптов, обработчиков и
  форм); письма 2–5 показывают `text`. `DemoSnapshot` и его поле `body` не менялись, тела строятся
  из тех же метаданных, что и список; в снимке `html` всегда `None` и не сериализуется
  (`skip_serializing_if`), поэтому JSON снимка не несёт документ — его отдаёт только `message_body`.
- Контракт `MessageBodyView` зеркалируется в `src/lib/types.ts`.

### Что уже есть в коде (подэтап 2.2.3, MessageViewer)

- `src/lib/components/MessageViewer.svelte` — просмотр письма основного интерфейса. Props:
  `messageId: number | null`; тело запрашивается `getMessageBody` → IPC `message_body`.
  Ответы устаревших запросов отбрасываются по счётчику `requestSeq` (быстрая смена письма).
- HTML-версия — только через `MessageFrame` (`html`, `title`, `messageId`); переключатель
  HTML/текст появляется, когда есть обе версии; текстовая — колонка с `pre-wrap`.
- Вложения — имена в чипах (демо-заглушка `Vec<String>`); скачивания/открытия нет до Этапа 5.
- Состояния: `messageId === null` → «Выберите письмо»; загрузка; `loaded`; `not_found`
  (код IPC `not_found`); ошибка с сообщением из `CommandError.message`; без HTML → текст;
  без текста (при html-режиме недоступен) → «нет текста для показа»; без вложений — секция
  не рендерится.
- `src/lib/api.ts` — добавлена обёртка `getMessageBody(messageId)`.
- `src/App.svelte` — вместо статического тела из снимка рендерит `<MessageViewer
  messageId={selectedId} />`; выбор письма через `MailListView.onselect`.
- Автовысота (дополнение подэтапа 2.2.3, 16.12.2026): `MessageFrame.svelte` после `load` запускает
  `startSizing(doc)` — `ResizeObserver` на `documentElement` и `body`, отложенное измерение через
  `requestAnimationFrame`, высота = максимум `scrollHeight`/`offsetHeight`/`getBoundingClientRect().height`
  у `body` + вертикальные поля (запасной вариант — `documentElement.scrollHeight`), не ниже 200 px.
  Смена высоты применяется только при реальном отличии (защита от цикла). Нет `ResizeObserver` или
  документ/высота недоступны → `frameHeight = null`, CSS-высота и внутренняя прокрутка. Очистка —
  `stopSizing()` + `resetFrameHeight()` в `detach()` (вызывается в `recreate()` и `onDestroy`).
  Состояние привязано к документу: `applyHeight`/`scheduleMeasure` проверяют `sizing.doc === doc` и
  `contentDocument() === doc`, старый колбэк после пересоздания не применяется. `LinkSpike` и
  диагностические критерии не менялись.
- Доступность и стили (подэтап 2.2.5, 16.12.2026): переключатель HTML/Текст — `role="group"` с
  `aria-pressed`, кнопки с `type="button"`, видимым `:focus-visible` и состояниями hover/active;
  загрузка/`not_found`/ошибка — `role="status"`/`role="alert"`/`aria-busy`; длинные тема, адреса,
  имена вложений и текст переносятся (`overflow-wrap: anywhere`, `min-width: 0`), горизонтального
  переполнения просмотрщика нет. В `MessageFrame` добавлен только `iframe:focus-visible`; sandbox,
  CSP, обработчики ссылок и автовысота без изменений.

### Что уже есть в коде (подэтапы 2.2.2 и 2.2.2-D, MessageFrame)

- `src/lib/types.ts` — `FrameEventKind`, `FrameHandlerCheck`, `FrameInspection`, `FrameReport`,
  `MessageFrameApi`: контракт кадра и его отчётов.
- `MessageFrame` интегрирован в `LinkSpike` (подэтап 2.2.2-D завершён 14.12.2026): LinkSpike —
  только диагностика и интерпретация отчётов, iframe и перехват — только в `MessageFrame`.
  `npm run check` и `npm run build` зелёные; визуальный рендер спайка в этой сессии не проверялся
  (браузерный инструмент недоступен), экран подтверждён пользователем ранее на этапе 2.1.

## 4. Зафиксированные решения (не менять самостоятельно)

Полный список с альтернативами и обоснованием — `docs/architecture.md` §1 (решения Р1–Р9 и Р12–Р16; номера Р10–Р11 пропущены — косметический дефект нумерации, см. §8) и §18
(отклонения от ТЗ). Без вашего согласия не меняются:

1. Tauri 2 + Svelte 5 SPA на Vite, без SvelteKit.
2. Gmail: чтение — REST API (`history.list`), отправка — SMTP. Gmail-IMAP и `messages.send`
   запрещены: один путь на операцию, без дублей.
3. `async-imap` за тонким фасадом-актором (крейт `imap` отклонён); переход на `imap-next`
   должен оставаться локальной правкой.
4. Модель меток: `message_labels` (письмо может быть в нескольких метках), одно поле «папка»
   не используется.
5. Курсоры: `accounts.gmail_history_id` + `mailboxes.uid_validity/uid_next/modseq`; JSON-колонки
   `sync_cursor` нет.
6. Тела писем — единое хранилище профиля с дедупликацией; в SQLite только учёт (`blobs`).
   Вложения не материализуются, извлекаются по требованию.
7. Поиск — FTS5 по извлечённому тексту (не по HTML), префиксный индекс; стемминга нет.
8. OAuth — на крейте `oauth2`; своим кодом только loopback-слушатель, проверка `state`,
   хранение токена. Минимальные scopes: Gmail `mail.google.com` + `openid email`;
   M365 `IMAP.AccessAsUser.All` + `SMTP.Send` + `offline_access` (+ `openid profile email`).
9. Секреты и токены — только Windows Credential Manager; в БД хранится `secret_ref`.
10. HTML писем: санитизация в Rust при приёме + показ в iframe с CSP `script-src 'none'`;
    ссылки перехватываются в родительском документе (не схемой `rustmail-link://`).
11. Отправка с неизвестным результатом (`uncertain`) **никогда** не повторяется автоматически —
    ни по таймеру, ни при старте приложения. Автопроверка копии через 60 с — только информация:
    `not_found` не даёт `failed`. Повтор — только по кнопке «Повторить отправку» с предупреждением
    о дубле, исходным `Message-ID` и сохранённым MIME; «Подтвердить отправку» — отдельное от
    серверного подтверждения действие человека (`confirmed_by='user'`). Записи `uncertain` и их
    блобы хранятся бессрочно, автоматического удаления нет (§14.3, §14.7, §10.5).
12. Шифрование БД и блобов сейчас **не делается** (ваше решение); путь добавления позже
    заложен в §13.4 и не требует перестройки хранилища.

## 5. Текущий статус

| Этап | Состояние |
|------|-----------|
| 0. Архитектурное проектирование | **выполнен** — `docs/architecture.md` v0.4 |
| 1. Каркас (Tauri 2 + Svelte, окно, IPC, сборка) | **выполнен и подтверждён** 14.12.2026 — workspace из двух крейтов, Tauri 2, Svelte 5 SPA, IPC-команды, демо-интерфейс; тесты и сборки зелёные (§7), приложение запущено пользователем на Windows 10 (§7.2) |
| 2. Интерфейс почтового клиента | **начат:** подэтап 2.1 (спайк перехвата ссылок) выполнен 14.12.2026 — все девять критериев подтверждены пользователем на Windows 10; на Windows 11 не проверен. Временное отклонение от `tauri-plugin-opener`/`tauri-plugin-dialog` — `docs/architecture.md` §12 п. 3. Подэтап 2.2.1 (контракт просмотра письма: `commands/html.rs`, `message_body`, `MessageBodyView`) выполнен 14.12.2026 в среде разработки — тесты, `fmt` и `clippy` зелёные (§7.1); визуальная проверка не требуется, экран не менялся. Подэтап 2.2.2 (выделение `MessageFrame.svelte` и интеграция в `LinkSpike`, включая исправления D-1–D-3a и финализацию D-4) выполнен 14.12.2026 — `npm run check` и `npm run build` зелёные; визуальный рендер после D-4 не проверялся. Подэтап 2.2.3 (просмотрщик письма `MessageViewer` на базе `MessageFrame`, запрос тела через `message_body`) выполнен 14.12.2026 — `npm run check`, `npm run build` и `cargo test --workspace --offline` зелёные; визуальный рендер в этой сессии не проверялся. Дополнение 2.2.3 (автоматическая высота iframe через `ResizeObserver` в `MessageFrame`) выполнено 16.12.2026 — `npm run check`, `npm run build`, `cargo test -p rustmail-core --lib` и `cargo test -p rustmail-app --lib` зелёные; визуальная проверка в этой сессии не выполнялась (браузерный инструмент недоступен). Подэтап 2.2.4 фактически закрыт вместе с `MessageViewer` (см. 2.2.3). Подэтап 2.2.5 (клавиатурная доступность, финальная стилизация `MessageViewer`/`MessageFrame`, документация) выполнен 16.12.2026 — `cargo fmt --all -- --check`, `cargo test --workspace --offline` (37 тестов), `cargo clippy --workspace --all-targets --offline -- -D warnings`, `npm run check`, `npm run build` зелёные; визуальная проверка в WebView2 (Windows 10) и на Windows 11 не выполнялась (браузерный инструмент недоступен). **Этап 2.2 завершён**, подэтапы 2.1–2.2.5 закрыты. **Этап 2 завершён** |
| 3. Локальная база данных и хранилище | **выполнен 16.12.2026** — миграция `0001_init.sql`
(13 таблиц + FTS5) по §9–11 `architecture.md`; репозитории аккаунтов, папок, писем, меток, тел,
вложений и блобов с транзакциями; FTS5-поиск с безопасным построением MATCH-запроса и BM25;
BlobStore `blobs/<aa>/<sha256>`; GC с окном защиты 24 ч и восстановлением после сбоев; миграции
применяются в `setup` до показа интерфейса. 67 тестов зелёные (§7.1). UI и Tauri-IPC для нового
слоя не добавлялись |
| 4. IMAP-аккаунты: подключение, проверка credentials, LIST, добавление/удаление, UI | **выполнен 16.12.2026** в среде разработки — `ImapProbe` на `async-imap` + `rustls` (только `tls`/`starttls`, сертификат проверяется), `SecretStore` (Windows Credential Manager `rustmail:<id>`), `AccountService` (verify/add с откатом/refresh/delete), миграция `0002_mailbox_role_all.sql` (роль `all`), IPC-команды `list_accounts`, `verify_imap_account`, `add_imap_account`, `refresh_account_mailboxes`, `delete_account`, панель «Аккаунты» в `AccountManager.svelte`. 100 тестов зелёные (§7.1). Вручную против реального IMAP-сервера и визуально в WebView2 не проверялся — требуется проверка пользователя. Тела писем, FETCH, MIME, IDLE, синхронизация, SMTP, OAuth не затрагивались |
| 5. Получение и отображение реальных писем | **выполнен** 16.12.2026 (см. 0.12), стабилизирован 16.12.2026 (0.13) и 17.12.2026 (0.14: i18n, имена вложений, внешние/CID-изображения по кнопке, массовые действия, большие литералы; 0.15–0.16: исправления ручного запуска; 0.17: курсорная пагинация списка, сортировка в SQLite, сверка флагов при синхронизации). Проверки §7.1 зелёные; ручная проверка на Windows 10 после 0.16 не выполнялась |
| 6–9 | не начаты |

Состояние рабочей директории на 14.12.2026: Git-репозиторий инициализирован (ветка `master`,
коммитов нет — все файлы в состоянии `untracked`), есть `RustMail_TZ.md`, `docs/`, workspace с
двумя крейтами, Svelte-фронтенд, `Cargo.lock` и `package-lock.json`. Каталоги `target/`, `dist/`,
`node_modules/` в `.gitignore`.

Подэтап 2.2.3 (просмотрщик письма `MessageViewer` на базе `MessageFrame`) выполнен 14.12.2026 —
`npm run check`, `npm run build` и `cargo test --workspace --offline` зелёные; визуальный рендер
в этой сессии не проверялся (браузерный инструмент недоступен). Подэтап 2.2.3 дополнен автовысотой
16.12.2026; подэтап 2.2.5 (доступность, финальная стилизация, документация) выполнен 16.12.2026 —
все проверки §7.1 зелёные, визуальная проверка WebView2 (Windows 10) и Windows 11 не выполнялась
(браузерный инструмент недоступен). **Этап 2.2 завершён.** **Следующий шаг:** этап 3 не начат и
требует вашего подтверждения. Открытые вопросы §9 (прежде всего `client_id` для Gmail и Outlook,
п. 1–2) к Этапу 7 понадобятся, закрывать их на Этапе 2 не обязательно.

## 6. Реализованные возможности

Каркас, просмотр демо-писем, локальное хранилище и управление IMAP-аккаунтами; получения и отправки писем пока нет.

- Собираемый Rust-workspace: `rustmail-core` (без Tauri) + `rustmail-app` (Tauri 2).
- Окно приложения 1280×820, тёмная тема, заголовок «RustMail», CSP без внешних источников.
- Четыре Tauri-команды каркаса: `app_info` (имя, версия приложения и ядра, identifier),
  `mailbox_snapshot` (демонстрационный снимок ящика), `message_body` (тело демо-письма; HTML
  только у письма 1) и `link_spike_fixture` (фикстура спайка 2.1).
- Этап 4 (16.12.2026): IMAP-аккаунты с реальным подключением — безопасное соединение (TLS или
  STARTTLS с проверкой сертификата), проверка учётных данных, получение списка папок через
  `LIST` (имена в modified UTF-7 декодируются, разделитель и special-use сохраняются, дубликаты
  обновляются по `remote_key`); пароль хранится только в Windows Credential Manager
  (`rustmail:<account_id>`), в SQLite — `secret_ref`, во frontend пароль не возвращается;
  добавление с откатом при ошибке сохранения, обновление папок, удаление аккаунта с каскадным
  удалением папок/писем/метаданных и последующим удалением секрета. IPC-команды:
  `list_accounts`, `verify_imap_account`, `add_imap_account`, `refresh_account_mailboxes`,
  `delete_account`. UI: модальная панель «Аккаунты» (`AccountManager.svelte`) — список аккаунтов
  с папками, форма добавления (отображаемое имя, email, host, порт, TLS/STARTTLS, логин, пароль,
  кнопки «Проверить подключение» и «Добавить аккаунт»), «Обновить папки», удаление с
  подтверждением. Секреты не пишутся в логи, `Debug` и сообщения IPC-ошибок.
- Демонстрационный интерфейс почтового клиента: боковая панель папок с непрочитанными, список
  писем, область просмотра, статус связи с Rust, кнопка «Проверить связь».
- Просмотр демо-письма (этап 2.2 завершён): `MessageViewer` с запросом тела через `message_body`,
  переключателем HTML/Текст и списком вложений; HTML — только через `MessageFrame` (sandbox
  `allow-same-origin`, CSP, перехват ссылок через `open_link`, автоматическая высота с fallback).
- Доменная модель в ядре (аккаунт, папка, письмо, адрес, флаги, ссылка на блоб) и правило
  `thread_key`/`normalize_subject`.
- Этап 3 (16.12.2026): миграция `0001_init.sql` с 13 таблицами и FTS5; репозитории
  `accounts`/`mailboxes`/`messages`/`blobs` и модуль `search` в `rustmail-core/src/adapters/
  sqlite/`; BlobStore и GC/восстановление (`adapters/files/blobstore.rs`,
  `services/maintenance.rs`); пул + миграции применяются в `setup` до открытия интерфейса,
  `StorageState` опубликован в Tauri state. Поиск ранжируется `bm25`, ввод пользователя
  экранируется. Почтовых функций и IPC-команд для нового слоя по-прежнему нет.

Чего нет: получения и отправки писем (FETCH, MIME, SMTP, Gmail, OAuth), фоновой синхронизации и IDLE,
поиска (UI), вложений (скачивание, MIME), настроек (UI), списка писем из реального аккаунта.
Слой локального хранения (миграции, репозитории, FTS5-поиск, BlobStore, GC) и управление
IMAP-аккаунтами (добавление, проверка, список папок, удаление) реализованы; почтовый экран
по-прежнему показывает демо-данные. Демо-данные лежат в `crates/rustmail-app/src/commands/demo.rs`
и удаляются на Этапе 5.

## 7. Проверки

Проверки разделены по месту выполнения. В среде разработки (песочница агента; Rust 1.100.1,
Node 26.13.0, MSVC 19.44) — таблица §7.1; на компьютере пользователя (Windows 10 Pro x64,
10.0.19045) — таблица §7.2.

### 7.1. В среде разработки (агент)

| Проверка | Результат |
|----------|-----------|
| `cargo check --workspace --offline` | ok, без предупреждений. Прогон 18.12.2026 после 0.31 |
| `cargo test --workspace --offline` | ok: 203 теста (`rustmail-core`: lib 73, `tests/accounts.rs` 24, `tests/blobstore.rs` 5, `tests/imap.rs` 4, `tests/maintenance.rs` 7, `tests/paging.rs` 10, `tests/repositories.rs` 9, `tests/search.rs` 6, `tests/sync.rs` 35; `rustmail-app` 30; пустые doctest), 0 падений. Прогон 18.12.2026 после 0.31 |
| `cargo fmt --all -- --check` | ok. Прогон 18.12.2026 после 0.31 |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | ok, 0 замечаний. Прогон 18.12.2026 после 0.31 |
| `npm install` | ok, 48 пакетов, 0 уязвимостей |
| `npm run build` | ok: `dist/index.html` + `assets` (JS 193.38 kB, CSS 39.25 kB). Прогон 18.12.2026 после 0.31 |
| `npm run check` (svelte-check) | ok: 0 ошибок, 0 предупреждений. Прогон 18.12.2026 после 0.31 |
| `node --test --test-isolation=none tests/*.test.ts` | ok: 82 теста (archiveAction, columnLayout, compose, folderTree, frameSizing, messagePaging, messageSort, selection), 0 падений. Прогон 18.12.2026 после 0.31 |
| `cargo tauri build --no-bundle` | ok: `target/release/rustmail-app.exe` (release, фронтенд собирается через `beforeBuildCommand`) |
| `cargo tauri dev` на Windows 10 (машина пользователя, 16.12.2026) | Окно/WebView2 создались, `setup` упал на `open_and_migrate`: `SQLITE_CANTOPEN (14)` — не создавался `%APPDATA%\app.rustmail.desktop` и терялся диск в `sqlite://`-URL. Исправлено в 0.10 (см. начало файла); после исправления запуск пользователем ещё не подтверждён |
| `npm run tauri dev` (smoke Этапа 3, 16.12.2026) | Vite на `:1420` и сборка прошли, окно не открылось — WebView2 вернул `HRESULT(0x8000FFFF)` (§8). Tauri создаёт окно из конфига раньше `setup`, поэтому `on_setup` (миграции, BlobStore, GC) не успевает вызваться: каталог `%APPDATA%/app.rustmail.desktop` не создан, логов SQLite/SQLx нет. Причина — песочница: Edge/Chromium здесь падает с «Отказано в доступе (0x5)» на IPC-канале. Реальная инициализация БД при запуске в среде агента не проверена; требуется запуск на машине пользователя |
| Запуск собранного exe | один запуск открыл окно с заголовком «RustMail» (процесс отвечал); последующие запуски — та же ошибка WebView2 |

Тесты ядра проверяют реальное поведение, а не заглушки: PRAGMA пула читаются из открытого
соединения, ключ треда строится по правилу §5, неизвестные биты флагов отбрасываются,
ошибочный URL базы отклоняется (этот тест нашёл реальный дефект — `SqliteConnectOptions`
принимает произвольную строку как путь к файлу; добавлена проверка схемы).

### 7.2. На компьютере пользователя (Windows 10)

| Проверка | Результат |
|----------|-----------|
| `cargo test --workspace` | ok: 16 passed, 0 failed (сообщено пользователем) |
| Запуск приложения на Windows 10 | окно RustMail открылось, демонстрационный интерфейс отображается корректно (подтверждено пользователем) |
| Ошибка `msedgewebview2.exe` `0x80000003` при первых запусках | перестала проявляться после действий пользователя; точная причина не установлена и исправление не атрибутировано (§8) |
| Подэтап 2.1: спайк перехвата ссылок (девять критериев) | **проверен пользователем на Windows 10**: `contentDocument` доступен, кадр остаётся `about:srcdoc`, inline-скрипт и `onclick` не выполняются, обработчики `click`/`auxclick`/`contextmenu`/`submit` установлены, обычный клик и `Enter` доходят до диалога, средняя кнопка не навигирует, `javascript:` и `file:` отклонены в Rust, прочие запрещённые схемы отклонены |
| Windows 11 | **не проверялся** — ни для каркаса, ни для спайка |
| Этап 4: добавление настоящего IMAP-аккаунта, список папок, удаление | **не проверялся** — в среде агента WebView2 недоступен; требуется ваша ручная проверка на Windows 10 |

Сборка установщика (MSI/NSIS) **не выполнялась** ни в одной из сред — она запланирована на Этап 9.

## 8. Известные проблемы и ограничения

- **WebView2 падал в среде разработки и при первых запусках у пользователя.** В песочнице агента
  `cargo tauri dev` и запуск release-exe дают `HRESULT(0x8000FFFF)` («Разрушительный сбой») —
  считаем ограничением песочницы. Причина уточнена 16.12.2026: в песочнице Chromium (Edge
  `--headless`) не может открыть IPC-канал (`Отказано в доступе (0x5)` в `platform_channel.cc`),
  поэтому WebView2 не стартует и окно не создаётся ещё до `setup` приложения. У пользователя при первых запусках падал `msedgewebview2.exe`
  с кодом `0x80000003`; после его действий ошибка перестала проявляться, окно открывается.
  **Точная причина не установлена, конкретное исправление не атрибутировано** — если ошибка
  вернётся, разбирать её заново (логи WebView2, версия Runtime 157.0.4341.42).
- **Сборка на этой машине шла через локальное зеркало crates.io.** `cargo`/`git`/`curl` в
  песочнице не проходят TLS (schannel), поэтому crates качались с локального HTTP-зеркала и
  временного `CARGO_HOME`; в проекте и глобальном конфиге ничего не менялось. На вашей машине
  достаточно обычного `cargo build`.
- **TypeScript 6.0.3 вместо 7.0.2** (см. §2): `svelte-check` 4.8 объявляет peer `^7.1.0`, стабильной
  7.1 нет. Это откат, разрешённый `architecture.md` §2; вернуть 7.x можно, когда выйдет 7.1.
- **Перехват ссылок подтверждён на Windows 10, на Windows 11 не проверялся.** Спайк 2.1 пройден
  пользователем на живом WebView2 (§7.2). Остаётся прогнать те же девять критериев на Windows 11;
  план B (панель «Ссылки в письме» без зависимости от WebView2) не понадобился.
- **Временное отклонение от плагинов Tauri.** Вместо `tauri-plugin-opener` и `tauri-plugin-dialog`
  используются `windows-sys` 0.61.2 (`MessageBoxW`/`ShellExecuteW`): crates нет в offline-кэше,
  загрузка с crates.io из среды разработки недоступна. Отклонение временное, условие пересмотра и
  границы замены — `docs/architecture.md` §12 п. 3.
- **Gmail: верификация приложения.** `https://mail.google.com/` — restricted scope; в статусе
  `Testing` refresh-токен живёт 7 дней. Требуется решение о верификации (`architecture.md` §13.3).
- **Gmail `historyId` протухает** за время простоя (от недели до часов) → полный ресинк;
  превентивный ресинк после 6 суток без синхронизации.
- **Проверка результата отправки недоступна** на IMAP-серверах, которые не сохраняют копию
  в «Отправленные» (частый случай): там `probe_state='unavailable'`, и судьбу письма решает
  человек. «Копия не найдена» тоже ничего не доказывает — индекс Gmail обновляется с задержкой,
  шлюзы переписывают `Message-ID` (§14.3).
- **Повтор отправки с тем же `Message-ID` не защищает от дубля у получателя**: дедупликацию по
  `Message-ID` делают не все серверы, а два письма с одинаковым `Message-ID` ломают цепочки
  в клиенте получателя. Это зафиксировано в предупреждении пользователю (§14.3, §14.7).
- **Записи `uncertain` накапливаются навсегда** — таково ваше решение. Побочный эффект: профиль
  может медленно расти, если человек не разбирает такие письма; квоты и TTL для них нет (§10.5).
- **Шифрования нет** (БД, блобы, FTS). Защита есть от выноса диска и копии профиля, но **не** от
  вредоносного процесса в сессии пользователя — это зафиксировано в модели угроз (§13.4).
- **`async-imap`** молодой крейт: риск дефекта в IDLE/CONDSTORE, митигация — фасад и
  интеграционные тесты (§17).
- **FTS5 без стемминга**: русская морфология покрывается только префиксным поиском.
- **Gmail batch-эндпоинт закрыт в 2023**: первичный синк 5 000 писем ≈ 100 с на пределе квоты.
- **Первая сборка каркаса выполнена** (§7): `cargo check`, тесты, `clippy`, `npm run build`,
  `cargo tauri build --no-bundle` — зелёные; запуск окна у пользователя подтверждён (§7.2).
- **Дефект нумерации в `architecture.md` §1**: в таблице решений после правки 0.1 → 0.2 остались
  номера Р1–Р9 и Р12–Р16, номера Р10–Р11 пропущены (строки при этом полные, содержание не
  потеряно). Файл по условиям задачи не правился — исправление ждёт вашего решения.

## 9. Открытые вопросы (нужно ваше решение)

Подробно — `docs/architecture.md` §18. Кратко:

1. **Outlook/Microsoft 365:** регистрируете приложение в Entra ID и даёте `client_id`, или
   Outlook уходит на Этап 9 как экспериментальный?
2. **Gmail OAuth:** нужен `client_id` типа «Desktop app» (регистрируете вы). Без него Этап 7
   проверяется только на моках и локальном фейковом сервере.
3. **Уведомления:** только INBOX или все папки с флагом «уведомлять»? По умолчанию: INBOX всегда,
   остальные — по флагу.
4. **Gmail-верификация:** проходим позже / остаёмся в `Testing` / переносим Gmail в конец плана.
5. ~~**Политика `uncertain`**~~ — **закрыто вами 14.12.2026:** автоповтора нет; автопроверка
   копии через 60 с остаётся, её `not_found` ничего не доказывает; повтор — только по кнопке
   с предупреждением и исходным `Message-ID`/MIME; «Подтвердить отправку» — отдельное действие
   человека; `uncertain` хранится бессрочно (§14.3, §14.7).
6. **Резервное копирование/экспорт** (`.eml`/mbox) и **локализация** — только как кандидаты
   на Этап 9; нужны ли они.
7. **Ключ для будущего шифрования:** DPAPI+TPM (не закрывает угрозу L2) или мастер-пароль
   (закрывает). Решается на Этапе 9, сейчас ничего не блокирует.
8. ~~**Подтверждение запуска окна**~~ — **закрыто 14.12.2026:** пользователь запустил приложение
   на Windows 10, окно открылось, демо-интерфейс отображается (§7.2). Этап 1 закрыт полностью.
9. **TypeScript:** оставляем 6.0.3 до выхода стабильной 7.1 (требование `svelte-check` 4.8)
   или откатываем `svelte-check` на 4.7.0 и возвращаем TS 7.0.2 — по умолчанию первое.

## 10. Правила работы

Из `RustMail_TZ.md` §1, §6, §7, §9 и договорённостей этой сессии:

1. **Строгая поэтапность.** Один этап — одна порция работы. Код вне текущего этапа не пишется.
2. **Остановка после этапа.** Каждый этап завершается отчётом по шаблону ТЗ §9 (что реализовано,
   изменённые файлы, архитектура, проверки, как проверить, что дальше) и **ожиданием подтверждения**.
3. **Сначала прочитать существующий код**, потом менять; правки — минимальные и по месту,
   в стиле окружающего кода.
4. **Зафиксированные решения (§4 этого файла) не меняются самостоятельно.** Если решение
   оказалось неверным — сказать об этом и ждать согласия, а не переделывать молча.
5. **Объяснять архитектуру** простым языком: зачем модуль, почему так, какие компромиссы.
6. **Не выдавать задуманное за сделанное.** Проверки указывать только реально выполненные,
   с результатом; непроверенное помечать как непроверенное.
7. **Секреты не попадают в код, логи и переписку**; пароли и токены — только в Credential Manager.
8. **Архитектурные изменения** фиксируются в `docs/architecture.md` (и ADR в `docs/adr/`
   при необходимости), а не только в чате.
