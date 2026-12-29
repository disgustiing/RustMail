/**
 * Типы IPC-контракта. Зеркалят Rust-структуры из `rustmail-core` и
 * `rustmail-app/src/commands`; формат полей — snake_case, как их отдаёт serde.
 */

export interface Address {
  name: string | null;
  email: string;
}

export type ProviderKind = "gmail" | "imap";
export type AuthKind = "oauth2" | "password";

export type MailboxRole =
  | "inbox"
  | "sent"
  | "drafts"
  | "trash"
  | "spam"
  | "archive"
  | "all"
  | "custom";

export interface Account {
  id: number;
  provider: ProviderKind;
  auth: AuthKind;
  email: string;
  display_name: string;
}

export interface Mailbox {
  id: number;
  account_id: number;
  name: string;
  role: MailboxRole;
}

export interface FolderView {
  mailbox: Mailbox;
  unread: number;
}

export interface MessageView {
  id: number;
  folder_id: number;
  from: Address;
  subject: string;
  snippet: string;
  sent_at: string;
  is_unread: boolean;
  has_attachments: boolean;
  has_remote_content: boolean;
}

export type MessageFilter =
  | "all"
  | "unread"
  | "read"
  | "with_attachments"
  | "without_attachments";

/** Страница списка писем: курсор следующей страницы (null — конец списка). */
export interface MessagePage {
  messages: MessageView[];
  next_cursor: string | null;
}

export interface AttachmentView {
  id: number;
  filename: string;
  mime: string;
  size: number;
  content_id: string | null;
  is_inline: boolean;
}

export interface MessageBodyView {
  id: number;
  subject: string;
  from: Address;
  to: Address[];
  cc?: Address[];
  rfc_message_id?: string | null;
  sent_at: string;
  text: string;
  /** Готовый HTML-документ с CSP; ключа нет или null — показываем только text. */
  html?: string | null;
  /** Санитизированный фрагмент тела (ammonia) без iframe-обёртки — для цитаты. */
  html_fragment?: string | null;
  attachments: AttachmentView[];
  has_remote_content?: boolean;
  /** Нормализованные данные рассылки; null у обычных писем. */
  newsletter?: NewsletterInfo | null;
  /** Отправитель в локальном списке блокировки аккаунта. */
  sender_blocked?: boolean;
}

export interface MailtoPlan {
  address: string;
  subject: string;
  body: string;
}

export interface UnsubscribePlan {
  https_url: string | null;
  mailto: MailtoPlan | null;
  one_click: boolean;
}

export interface NewsletterInfo {
  list_id: string | null;
  list_name: string | null;
  sender_email: string | null;
  unsubscribe: UnsubscribePlan;
  archive_url: string | null;
}

export interface NewsletterMessages {
  /** `list` — фильтр по List-ID, `sender` — fallback по адресу отправителя. */
  mode: "list" | "sender";
  key: string;
  total: number;
  messages: MessageView[];
}

export interface OneClickRedirectInfo {
  status: number;
  scheme?: string;
  host?: string;
}

export interface OneClickOutcome {
  /** `ok` | `uncertain` | `failed` */
  status: string;
  code: string;
  http_status: number | null;
  /** Безопасная диагностика редиректа: только статус, схема и домен. */
  redirect?: OneClickRedirectInfo;
}

export interface BlockedSenderView {
  email: string;
  created_at: string;
}

export interface SyncSummary {
  mailboxId: number;
  fetched: number;
  stored: number;
  duplicates: number;
  deleted: number;
  skippedMalformed: number;
  /** Письма, которые не удалось обработать; курсор за них не продвинут. */
  failed?: number;
  failures?: MessageFailure[];
  uidValidity: number | null;
  uidNext: number | null;
  totalCount: number;
  unreadCount: number;
}

/** Событие `sync-progress` во время синхронизации всех папок аккаунта. */
export interface SyncProgress {
  accountId: string;
  mailboxId: number;
  mailboxName: string;
  /** Номер папки в очереди, начиная с 1. */
  index: number;
  total: number;
  /** `started` | `done` | `error` */
  state: string;
  error: string | null;
}

export interface AccountSyncedEvent {
  accountId: string;
}

export interface FolderSyncResult {
  mailboxId: number;
  mailboxName: string;
  ok: boolean;
  error: string | null;
  summary: SyncSummary | null;
}

export interface AccountSyncSummary {
  accountId: string;
  foldersTotal: number;
  foldersSucceeded: number;
  foldersFailed: number;
  fetched: number;
  stored: number;
  failedMessages?: number;
  results: FolderSyncResult[];
}

/** Письмо, которое не удалось обработать при синхронизации. */
export interface MessageFailure {
  uid: number;
  reason: string;
}

/** Результат массовой операции над письмами. */
/** Реальное число писем папки в локальной базе. */
export interface FolderCountView {
  total: number;
  unread: number;
}

export interface BulkResult {
  requested: number;
  processed: number;
  failed: number;
  errors: string[];
}

/** Куда вернулось одно письмо при восстановлении из корзины. */
export interface RestoredMessage {
  messageId: number;
  mailboxId: number;
  fellBackToInbox: boolean;
}

/** Ответ `restore_from_trash`: массовый итог и карта «письмо → папка». */
export interface RestoreResult extends BulkResult {
  fellBackToInbox: boolean;
  restored: RestoredMessage[];
}

/** Ответ `load_remote_images`: HTML с загруженными картинками и статистика. */
export interface RemoteImagesView {
  html: string;
  loaded: number;
  failed: number;
  errors: string[];
}

/** Ответ `mark_message_seen`: письмо помечено прочитанным на сервере и локально. */
export interface SeenResult {
  is_unread: boolean;
}

/** Сегмент текстового тела письма: обычный текст или проверенная ссылка. */
export type TextSegment =
  | { type: "text"; text: string }
  | { type: "link"; text: string; href: string };

/** Ответ `save_attachment`: файл записан или пользователь отменил диалог. */
export interface SaveAttachmentOutcome {
  status: "saved" | "cancelled";
  path: string | null;
  filename: string;
}

/** Демонстрационный снимок ящика (Этап 1, данных из БД ещё нет). */
export interface DemoSnapshot {
  account: Account;
  folders: FolderView[];
  messages: MessageView[];
  body: MessageBodyView;
}

export interface AppInfo {
  name: string;
  version: string;
  core_version: string;
  identifier: string;
}

/** Решение по ссылке из письма: подтверждено пользователем или отклонено. */
export type LinkDecision = "opened" | "cancelled";

/** Ответ команды `open_link` — адрес уже проверен в Rust. */
export interface OpenLinkOutcome {
  decision: LinkDecision;
  href: string;
  host: string | null;
}

/** Фикстура спайка 2.1: разметка письма и её CSP приходят из Rust. */
export interface LinkSpikeFixture {
  html: string;
  csp: string;
  cases: string[];
}

/** События письма, перехватываемые в кадре. */
export type FrameEventKind = "click" | "auxclick" | "contextmenu" | "submit";

/** Результат функциональной проверки: дошло ли каждое событие до перехватчика. */
export interface FrameHandlerCheck {
  click: boolean;
  auxclick: boolean;
  contextmenu: boolean;
  submit: boolean;
  /** Хотя бы одно событие вызвало переход — проверка не пройдена. */
  navigated: boolean;
}

/** Снимок живого кадра для диагностики. */
export interface FrameInspection {
  /** "—", "(нет доступа…)", `about:srcdoc` или адрес навигации. */
  href: string;
  hasDocument: boolean;
  sandbox: string;
  /** CSP из `<meta http-equiv>` живого документа. */
  csp: string | null;
  /** Число слушателей, фактически навешанных на текущий документ. */
  handlers: number;
  recreations: number;
}

/** События, которые `MessageFrame` сообщает наружу через `onreport`. */
export type FrameReport =
  | { type: "load"; href: string | null; hasDocument: boolean; handlers: number; csp: string | null }
  | { type: "attach"; handlers: number }
  | { type: "unavailable"; reason: string }
  | { type: "navigate"; kind: FrameEventKind; href: string }
  | { type: "submit" }
  | { type: "opened" | "cancelled"; href: string }
  | { type: "rejected"; href: string; error: unknown }
  | { type: "recreated"; reason: "document" | "manual" | "backstop" }
  | { type: "backstop-stop"; href: string };

/** Режим защищённого соединения IMAP (незашифрованный не поддерживается). */
export type ImapSecurity = "tls" | "starttls";

/** Ввод формы добавления IMAP-аккаунта. Пароль не сохраняется во frontend. */
export interface AccountAddInput {
  displayName: string;
  email: string;
  imapHost: string;
  imapPort: number;
  imapSecurity: ImapSecurity;
  username: string;
  password: string;
}

/** Папка из проверочного LIST (до сохранения аккаунта). */
export interface VerifiedMailbox {
  remoteKey: string;
  name: string;
  role: MailboxRole;
  delimiter: string | null;
}

export interface AccountMailbox {
  id: number;
  remoteKey: string;
  name: string;
  role: MailboxRole;
  delimiter: string | null;
  totalCount: number;
  unreadCount: number;
}

/** Настройки SMTP аккаунта, видимые во frontend: без пароля, только его наличие. */
export interface SmtpSettingsView {
  host: string;
  port: number;
  security: ImapSecurity;
  username: string;
  hasPassword: boolean;
}

/** Ввод формы SMTP-настроек; пустой пароль сохраняет ранее заданный секрет. */
export interface SmtpSettingsInput {
  host: string;
  port: number;
  security: ImapSecurity;
  username: string;
  password: string;
}

/** Публичная конфигурация Google OAuth: Client ID не является секретом. */
/** Доступно ли подключение Google в этой сборке; credentials в UI не передаются. */
export interface GoogleOAuthConfig {
  configured: boolean;
}

/** Итог синхронизации Gmail (без токенов и тел писем). */
export interface GmailSyncSummary {
  accountId: string;
  mode: "full" | "history" | string;
  labels: number;
  added: number;
  updated: number;
  deleted: number;
  historyId: string;
}

/** Результат запуска входа Google: только номер попытки для отмены. */
export interface GoogleLoginStarted {
  attemptId: number;
}

/** Безопасное событие завершения входа Google; токенов здесь нет. */
export interface GoogleLoginFinished {
  attemptId: number;
  status: "connected" | "cancelled" | "error";
  accountId: string | null;
  email: string | null;
  code: string | null;
  message: string | null;
}

/** Сохранённый аккаунт. Пароль и secret_ref сюда не входят. */
export interface AccountView {
  gmailPermission: "unknown" | "read_only" | "read_write";
  id: string;
  backend: "imap" | "gmail_rest" | "unsupported";
  email: string;
  displayName: string | null;
  username: string;
  authKind: AuthKind;
  imapHost: string;
  imapPort: number;
  imapSecurity: ImapSecurity;
  smtp: SmtpSettingsView | null;
  isEnabled: boolean;
  mailboxes: AccountMailbox[];
}

/** Ввод отправки письма для IPC `send_message`. */
export interface OutgoingInput {
  accountId: string;
  fromEmail: string;
  fromName: string | null;
  to: string[];
  cc: string[];
  bcc: string[];
  subject: string;
  text: string | null;
  html: string | null;
  inReplyTo?: string | null;
  references?: string[];
  replyToMessageId?: number | null;
  forwardMessageId?: number | null;
}

/** Итог сохранения копии в «Отправленные» (не влияет на успех SMTP). */
export type SentCopy =
  | { kind: "saved" }
  | { kind: "failed"; reason: string }
  | { kind: "noSentFolder" };

/** Результат отправки из Rust. `indeterminate` — SMTP мог принять письмо. */
export type SendReport =
  | { kind: "sent"; messageId: string; copy: SentCopy }
  | { kind: "indeterminate"; messageId: string; detail: string };

export interface CommandError {
  code: string;
  message: string;
}

/** Императивный API кадра, получаемый через `bind:api`. */
export interface MessageFrameApi {
  inspect(): FrameInspection;
  readWindowFlag(name: string): boolean | null;
  /** Диспетчеризует четыре реальных события на документ кадра. */
  checkHandlers(): FrameHandlerCheck;
  recreate(reason?: "manual"): void;
  reset(): void;
}

/* ---------- Черновики (Этап 6.4) ---------- */

/* ---------- Вложения черновиков (Этап 6.5) ---------- */

/** Файл, выбранный в системном окне выбора файлов (`pick_attachment_files`). */
export interface PickedAttachmentFile {
  fileName: string;
  size: number;
  bytes: number[] | null;
}

/** Вложение черновика, возвращаемое IPC-командами вложений. */
export interface DraftAttachmentView {
  id: number;
  draftId: string;
  fileName: string;
  mimeType: string;
  size: number;
}

/** Формат тела черновика, как его хранит SQLite в `drafts.body_format`. */
export type DraftBodyFormat = "text" | "html";

/** Черновик, который возвращают IPC-команды `list_drafts`/`get_draft`/`save_draft`. */
export interface DraftView {
  id: string;
  accountId: string;
  to: Address[];
  cc: Address[];
  bcc: Address[];
  subject: string;
  body: string;
  bodyHtml: string | null;
  bodyFormat: DraftBodyFormat;
  inReplyTo?: string | null;
  references?: string[];
  syncedToServer: boolean;
  syncError: string | null;
  sendState: "active" | "syncing" | "deleting" | "sending" | "indeterminate" | "sent_pending_cleanup";
  contentRevision: number;
  recoveryRequired: boolean;
  updatedAt: number;
}

/** Вход `save_draft`: содержимое редактора без привязки к ID аккаунта. */
export interface DraftContentInput {
  to: Address[];
  cc: Address[];
  bcc: Address[];
  subject: string;
  body: string;
  bodyHtml: string | null;
  bodyFormat: DraftBodyFormat;
  inReplyTo?: string | null;
  references?: string[];
}

/** Итог `sync_draft`: выгружен ли черновик в серверную папку Drafts. */
export type DraftSyncState =
  | { kind: "synced" }
  | { kind: "localOnly"; reason: string }
  | { kind: "failed"; reason: string };

/** Глобальные настройки приватности (`get_app_settings`/`set_app_settings`). */
export interface AppSettings {
  /** Подтверждать перед каждым One-Click POST (RFC 8058). */
  one_click_confirm: boolean;
  /** Загружать внешние изображения сразу при открытии письма. */
  auto_load_images: boolean;
  /** Показывать системные уведомления о новых письмах во «Входящих». */
  notify_new_mail: boolean;
}
