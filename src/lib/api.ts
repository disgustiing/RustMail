import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

import type {
  AccountAddInput,
  AccountSyncedEvent,
  AccountSyncSummary,
  AccountView,
  AppInfo,
  AppSettings,
  BlockedSenderView,
  NewsletterMessages,
  OneClickOutcome,
  DraftContentInput,
  DraftAttachmentView,
  DraftSyncState,
  DraftView,
  BulkResult,
  DemoSnapshot,
  FolderCountView,
  GmailSyncSummary,
  GoogleLoginStarted,
  GoogleOAuthConfig,
  LinkSpikeFixture,
  MessageBodyView,
  MessagePage,
  OpenLinkOutcome,
  PickedAttachmentFile,
  OutgoingInput,
  RemoteImagesView,
  RestoreResult,
  SaveAttachmentOutcome,
  SeenResult,
  SendReport,
  SmtpSettingsInput,
  SyncProgress,
  SyncSummary,
  TextSegment,
  VerifiedMailbox,
} from "./types";
import type { MessageSort } from "./messageSort";
import type { MessageFilter } from "./messageFilter";

/** Проверка связи: команда возвращает версию приложения и версию ядра. */
export function getAppInfo(): Promise<AppInfo> {
  return invoke<AppInfo>("app_info");
}

/** Снимок ящика для интерфейса. На Этапе 1 данные демонстрационные. */
export function getMailboxSnapshot(): Promise<DemoSnapshot> {
  return invoke<DemoSnapshot>("mailbox_snapshot");
}

/**
 * Спайк 2.1. Единственный путь наружу: Rust сам проверяет адрес, спрашивает
 * подтверждение и только потом передаёт ссылку оболочке Windows.
 */
export function openLink(
  href: string,
  messageId?: number,
  confirmed?: boolean,
): Promise<OpenLinkOutcome> {
  return invoke<OpenLinkOutcome>("open_link", { href, messageId, confirmed });
}

/** Глобальные настройки приватности; отсутствующие значения не ломают UI. */
export function getAppSettings(): Promise<AppSettings> {
  return invoke<AppSettings>("get_app_settings");
}

/** Сохраняет настройки приватности и возвращает нормализованные значения. */
export function setAppSettings(settings: AppSettings): Promise<AppSettings> {
  return invoke<AppSettings>("set_app_settings", { settings });
}

/** Диагностическое системное уведомление через тот же Windows Toast, что и письма. */
export function sendTestNotification(): Promise<void> {
  return invoke<void>("send_test_notification");
}

/** RFC 8058 One-Click отписка; вызывается только после подтверждения в UI. */
export function newsletterOneClick(messageId: number): Promise<OneClickOutcome> {
  return invoke<OneClickOutcome>("newsletter_one_click", { messageId });
}

/** Открывает подготовленный mailto-запрос отписки в системном почтовом обработчике. */
export function newsletterOpenMailto(messageId: number): Promise<void> {
  return invoke<void>("newsletter_open_mailto", { messageId });
}

/** Все письма одной рассылки: по List-ID либо fallback по адресу отправителя. */
export function newsletterMessages(
  accountId: string,
  listId: string | null,
  sender: string | null,
  limit?: number,
): Promise<NewsletterMessages> {
  return invoke<NewsletterMessages>("newsletter_messages", {
    accountId,
    listId,
    sender,
    limit,
  });
}

export function blockSender(accountId: string, email: string): Promise<void> {
  return invoke<void>("block_sender", { accountId, email });
}

export function unblockSender(accountId: string, email: string): Promise<boolean> {
  return invoke<boolean>("unblock_sender", { accountId, email });
}

export function listBlockedSenders(accountId: string): Promise<BlockedSenderView[]> {
  return invoke<BlockedSenderView[]>("list_blocked_senders", { accountId });
}

/** Спайк 2.1: разметка тестового «письма» приходит из Rust. */
export function getLinkSpikeFixture(): Promise<LinkSpikeFixture> {
  return invoke<LinkSpikeFixture>("link_spike_fixture");
}

/**
 * Тело письма (метаданные, текст, HTML-документ с CSP и вложения).
 * Неизвестный id отклоняется с ошибкой `{ code: "not_found", ... }`.
 */
export function getMessageBody(
  messageId: number,
  opId?: number,
): Promise<MessageBodyView> {
  return invoke<MessageBodyView>("message_body", { messageId, opId: opId ?? null });
}

/** Сохранённые аккаунты и их папки. Пароли наружу не возвращаются. */
export function listAccounts(): Promise<AccountView[]> {
  return invoke<AccountView[]>("list_accounts");
}

/** Проверка подключения без сохранения: TLS, LOGIN, LIST. */
export function verifyImapAccount(
  request: AccountAddInput,
): Promise<VerifiedMailbox[]> {
  return invoke<VerifiedMailbox[]>("verify_imap_account", { request });
}

/** Проверяет подключение, сохраняет секрет в Credential Manager и аккаунт в БД. */
export function addImapAccount(request: AccountAddInput): Promise<AccountView> {
  return invoke<AccountView>("add_imap_account", { request });
}

/** Повторный LIST для сохранённого аккаунта; папки обновляются без дубликатов. */
export function refreshAccountMailboxes(id: string): Promise<AccountView> {
  return invoke<AccountView>("refresh_account_mailboxes", { id });
}

/** Удаляет аккаунт, его папки/письма (каскад) и секрет. */
export function deleteAccount(id: string): Promise<void> {
  return invoke<void>("delete_account", { id });
}

/** Настроен ли Google OAuth в этой сборке (credentials задаются при сборке). */
export function getGoogleOAuthConfig(): Promise<GoogleOAuthConfig> {
  return invoke<GoogleOAuthConfig>("get_google_oauth_config");
}

/** Открывает системный браузер для входа Google и возвращает номер попытки. */
export function startGoogleLogin(): Promise<GoogleLoginStarted> {
  return invoke<GoogleLoginStarted>("start_google_login");
}

/** Инкрементальное согласие Gmail для существующего Google-аккаунта. */
export function startGoogleGmailConsent(accountId: string): Promise<GoogleLoginStarted> {
  return invoke<GoogleLoginStarted>("start_google_gmail_consent", { accountId });
}

export function startGoogleGmailWriteConsent(accountId: string): Promise<GoogleLoginStarted> {
  return invoke<GoogleLoginStarted>("start_google_gmail_write_consent", { accountId });
}

/** Синхронизирует Gmail-аккаунт через Gmail REST API (история или полная). */
export function syncGmailAccount(accountId: string): Promise<GmailSyncSummary> {
  return invoke<GmailSyncSummary>("sync_gmail_account", { accountId });
}

/** Обновляет список меток Gmail в локальных папках аккаунта. */
export function refreshGmailLabels(accountId: string): Promise<VerifiedMailbox[]> {
  return invoke<VerifiedMailbox[]>("refresh_gmail_labels", { accountId });
}

/** Отменяет только указанную попытку входа; чужие номера игнорируются. */
export function cancelGoogleLogin(attemptId: number): Promise<boolean> {
  return invoke<boolean>("cancel_google_login", { attemptId });
}

/** Страница локально сохранённых писем папки (сортировка и курсор — в SQLite). */
export function listMessages(
  mailboxId: number,
  options: {
    sort?: MessageSort;
    filter?: MessageFilter;
    cursor?: string | null;
    limit?: number;
  } = {},
): Promise<MessagePage> {
  return invoke<MessagePage>("list_messages", {
    mailboxId,
    sort: options.sort ?? "newest",
    filter: options.filter ?? "all",
    cursor: options.cursor ?? null,
    limit: options.limit ?? 200,
  });
}

/** Реальное число писем папки в локальной базе (не зависит от лимита списка). */
export function countMessages(mailboxId: number): Promise<FolderCountView> {
  return invoke<FolderCountView>("count_messages", { mailboxId });
}

/** Обновляет папку через backend аккаунта (Gmail REST или IMAP). */
export function syncMailbox(
  accountId: string,
  mailboxId: number,
): Promise<SyncSummary> {
  return invoke<SyncSummary>("sync_mailbox", { accountId, mailboxId });
}

/** Синхронизирует все папки аккаунта; ход работы приходит событиями `sync-progress`. */
export function syncAccount(accountId: string): Promise<AccountSyncSummary> {
  return invoke<AccountSyncSummary>("sync_account", { accountId });
}

/** Подписка на прогресс синхронизации всех папок; возвращает функцию отписки. */
export function onSyncProgress(
  handler: (progress: SyncProgress) => void,
): Promise<UnlistenFn> {
  return listen<SyncProgress>("sync-progress", (event) => handler(event.payload));
}

/**
 * Событие после локального обновления аккаунта (например, после отправки).
 * Интерфейс перечитывает папки, счётчики и открытую папку из локальной БД.
 */
export function onAccountSynced(
  handler: (event: AccountSyncedEvent) => void,
): Promise<UnlistenFn> {
  return listen<AccountSyncedEvent>("account-synced", (event) =>
    handler(event.payload),
  );
}

/** Отмечает письмо прочитанным на сервере; при ошибке сервера локальный флаг не меняется. */
export function markMessageSeen(messageId: number): Promise<SeenResult> {
  return invoke<SeenResult>("mark_message_seen", { messageId });
}

/** Массово отмечает выбранные письма прочитанными на сервере и локально. */
export function markMessagesSeen(
  mailboxId: number,
  messageIds: number[],
): Promise<BulkResult> {
  return invoke<BulkResult>("mark_messages_seen", { mailboxId, messageIds });
}

/** Отмечает письмо непрочитанным (Gmail REST). */
export function markMessageUnread(messageId: number): Promise<SeenResult> {
  return invoke<SeenResult>("mark_message_unread", { messageId });
}

/** Массово отмечает выбранные письма непрочитанными (Gmail REST). */
export function markMessagesUnread(
  mailboxId: number,
  messageIds: number[],
): Promise<BulkResult> {
  return invoke<BulkResult>("mark_messages_unread", { mailboxId, messageIds });
}

/** Отмечает все непрочитанные письма папки прочитанными. */
export function markMailboxSeen(mailboxId: number): Promise<BulkResult> {
  return invoke<BulkResult>("mark_mailbox_seen", { mailboxId });
}

/** Перемещает выбранные письма в папку с ролью archive, spam или trash. */
export function moveMessages(
  mailboxId: number,
  messageIds: number[],
  targetRole: "archive" | "spam" | "trash" | "inbox",
): Promise<BulkResult> {
  return invoke<BulkResult>("move_messages", { mailboxId, messageIds, targetRole });
}

/** Перемещает все письма папки (серверная выборка, без лимита списка). */
export function moveMailboxMessages(
  mailboxId: number,
  targetRole: "archive" | "spam" | "trash" | "inbox",
): Promise<BulkResult> {
  return invoke<BulkResult>("move_mailbox_messages", { mailboxId, targetRole });
}

/** Возвращает выбранные письма из корзины в исходные папки. */
export function restoreFromTrash(
  mailboxId: number,
  messageIds: number[],
): Promise<RestoreResult> {
  return invoke<RestoreResult>("restore_from_trash", { mailboxId, messageIds });
}

/** Безвозвратно удаляет выбранные письма из корзины (IMAP \Deleted + EXPUNGE). */
export function deleteForever(
  mailboxId: number,
  messageIds: number[],
): Promise<BulkResult> {
  return invoke<BulkResult>("delete_forever", { mailboxId, messageIds });
}

/** Загружает внешние изображения письма только по явному запросу пользователя. */
export function loadRemoteImages(messageId: number): Promise<RemoteImagesView> {
  return invoke<RemoteImagesView>("load_remote_images", { messageId });
}

/** Разбивает текст письма на сегменты; ссылки проверяются в Rust. */
export function splitTextLinks(text: string): Promise<TextSegment[]> {
  return invoke<TextSegment[]>("split_text_links", { text });
}

/** Открывает диалог «Сохранить как» и записывает вложение после проверки SHA-256. */
export function saveAttachment(attachmentId: number): Promise<SaveAttachmentOutcome> {
  return invoke<SaveAttachmentOutcome>("save_attachment", { attachmentId });
}

/** Сохраняет SMTP-настройки аккаунта; пустой пароль не затирает сохранённый. */
export function setSmtpSettings(
  accountId: string,
  request: SmtpSettingsInput,
): Promise<AccountView> {
  return invoke<AccountView>("set_smtp_settings", { accountId, request });
}

/** Проверяет подключение и вход на SMTP-сервер с сохранёнными настройками. */
export function verifySmtpSettings(accountId: string): Promise<void> {
  return invoke<void>("verify_smtp_settings", { accountId });
}

/** Отправляет письмо через SMTP; при `indeterminate` повторять отправку автоматически нельзя. */
export function sendMessage(
  request: OutgoingInput,
  draftId: string | null = null,
): Promise<SendReport> {
  return invoke<SendReport>("send_message", { request, draftId });
}

/** Список локальных черновиков аккаунта (новые сверху). */
export function listDrafts(accountId: string): Promise<DraftView[]> {
  return invoke<DraftView[]>("list_drafts", { accountId });
}

/** Полный черновик по устойчивому ID. */
export function getDraft(draftId: string): Promise<DraftView> {
  return invoke<DraftView>("get_draft", { draftId });
}

export function resolveDraftSend(draftId: string, confirmedSent: boolean): Promise<void> {
  return invoke<void>("resolve_draft_send", { draftId, confirmedSent });
}

/** Локальное создание/обновление черновика; возвращает запись с ID. */
export function saveDraft(
  accountId: string,
  draftId: string | null,
  content: DraftContentInput,
  expectedRevision: number | null = null,
): Promise<DraftView> {
  return invoke<DraftView>("save_draft", { accountId, draftId, content, expectedRevision });
}

/** Выгружает черновик в серверную папку Drafts; локальная копия не трогается. */
export function syncDraft(draftId: string): Promise<DraftSyncState> {
  return invoke<DraftSyncState>("sync_draft", { draftId });
}

export function recoverDraftSync(draftId: string): Promise<DraftSyncState> {
  return invoke<DraftSyncState>("recover_draft_sync", { draftId });
}

export function resolveDraftAppend(draftId: string): Promise<void> {
  return invoke<void>("resolve_draft_append", { draftId });
}

export function resolveDraftDelete(draftId: string): Promise<void> {
  return invoke<void>("resolve_draft_delete", { draftId });
}

/** Удаляет черновик локально (серверная копия — best-effort). */
export function deleteDraft(draftId: string): Promise<void> {
  return invoke<void>("delete_draft", { draftId });
}

/** Прикрепляет файл к черновику: backend сам проверяет имя, MIME и лимиты. */
export function attachDraftFile(
  draftId: string,
  fileName: string,
  claimedMime: string | null,
  bytes: Uint8Array,
): Promise<DraftAttachmentView> {
  return invoke<DraftAttachmentView>("attach_draft_file", {
    draftId,
    fileName,
    claimedMime,
    bytes: Array.from(bytes),
  });
}

/** Открывает системное окно выбора файлов (мультивыбор); отмена — пустой список. */
export function pickAttachmentFiles(): Promise<PickedAttachmentFile[]> {
  return invoke<PickedAttachmentFile[]>("pick_attachment_files");
}

/** Убирает вложение из черновика. */
export function removeDraftAttachment(
  draftId: string,
  attachmentId: number,
): Promise<void> {
  return invoke<void>("remove_draft_attachment", { draftId, attachmentId });
}

/** Вложения черновика, сохранённые в SQLite (восстановление при открытии). */
export function listDraftAttachments(
  draftId: string,
): Promise<DraftAttachmentView[]> {
  return invoke<DraftAttachmentView[]>("list_draft_attachments", { draftId });
}
