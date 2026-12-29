/**
 * Модель создаваемого письма и валидация адресатов. Не зависит от Svelte и от
 * конкретного редактора содержимого: `ComposeBody` уже различает plain text и
 * HTML, чтобы на этапе SMTP подключить любой рендерер без смены контракта.
 */

export interface ComposeAddress {
  /** Отображаемое имя; для поля ввода адреса обычно null. */
  name: string | null;
  email: string;
}

export type ComposeBodyFormat = "text/plain" | "text/html";

export const HTML_BODY_FORMAT: ComposeBodyFormat = "text/html";
export const PLAIN_BODY_FORMAT: ComposeBodyFormat = "text/plain";

/** Вариант формата для сохранения черновика (`save_draft`). */
export function draftFormatOf(format: ComposeBodyFormat): "html" | "text" {
  return format === HTML_BODY_FORMAT ? "html" : "text";
}

/** Содержимое письма в формате, не привязанном к компоненту редактора. */
export interface ComposeBody {
  format: ComposeBodyFormat;
  content: string;
}

/** Структура письма, которую на следующем этапе получит SMTP-отправка. */
export interface OutgoingMessage {
  from: ComposeAddress | null;
  to: ComposeAddress[];
  cc: ComposeAddress[];
  bcc: ComposeAddress[];
  subject: string;
  body: ComposeBody;
  /** Message-ID исходного письма для ответа (In-Reply-To). */
  inReplyTo: string | null;
  /** Цепочка Message-ID ответа (References); пусто для пересылки. */
  references: string[];
  /** Локальный id письма-источника ответа (для Gmail threadId). */
  replyToMessageId?: number | null;
  /** Локальный id пересылаемого письма (для Gmail вложений). */
  forwardMessageId?: number | null;
}

export type RecipientField = "to" | "cc" | "bcc";

/** UI-состояние редактора; отделено от `OutgoingMessage`. */
export interface ComposeDraft {
  accountId: string | null;
  to: ComposeAddress[];
  /** Message-ID исходного письма для ответа (In-Reply-To). */
  inReplyTo?: string | null;
  /** Цепочка Message-ID ответа (References); пусто для пересылки. */
  references?: string[];
  /** Локальный id письма-источника ответа (для Gmail threadId). */
  replyToMessageId?: number | null;
  /** Локальный id пересылаемого письма (для Gmail вложений). */
  forwardMessageId?: number | null;
  cc: ComposeAddress[];
  bcc: ComposeAddress[];
  subject: string;
  /** Текст режима plain text. */
  body: string;
  /** HTML режима rich text; хранится отдельно и не конвертируется на лету. */
  bodyHtml: string;
  /** Активный режим редактора содержимого. */
  bodyFormat: ComposeBodyFormat;
}

export interface RecipientParseResult {
  addresses: ComposeAddress[];
  invalid: string[];
}

const EMAIL_RE =
  /^[^\s@,;<>()[\]"\\]+@[^\s@,;<>()[\]"\\]+\.[^\s@,;<>()[\]"\\]{2,}$/;

export function isValidEmail(email: string): boolean {
  const value = email.trim();
  return value.length <= 254 && EMAIL_RE.test(value);
}

/** Разбирает «Имя <a@b.ru>» или «a@b.ru»; некорректный ввод возвращает null. */
export function parseAddress(raw: string): ComposeAddress | null {
  const value = raw.trim();
  if (!value) return null;
  const angle = /^(.*)<([^<>]+)>$/.exec(value);
  if (angle) {
    const email = angle[2].trim();
    if (!isValidEmail(email)) return null;
    const name = angle[1].trim().replace(/^"(.*)"$/, "$1").trim();
    return { name: name || null, email };
  }
  if (!isValidEmail(value)) return null;
  return { name: null, email: value };
}

function splitRaw(input: string): string[] {
  return input
    .split(/[,;]+/)
    .map((part) => part.trim())
    .filter((part) => part.length > 0);
}

/** Разбирает список адресов из одного поля ввода. */
export function parseRecipients(input: string): RecipientParseResult {
  const addresses: ComposeAddress[] = [];
  const invalid: string[] = [];
  for (const raw of splitRaw(input)) {
    const address = parseAddress(raw);
    if (address) addresses.push(address);
    else invalid.push(raw);
  }
  return { addresses, invalid };
}

export function emptyDraft(accountId: string | null): ComposeDraft {
  return {
    accountId,
    to: [],
    cc: [],
    bcc: [],
    subject: "",
    body: "",
    bodyHtml: "",
    bodyFormat: "text/plain",
  };
}

export function isDraftDirty(draft: ComposeDraft): boolean {
  return (
    draft.to.length > 0 ||
    draft.cc.length > 0 ||
    draft.bcc.length > 0 ||
    draft.subject.trim().length > 0 ||
    draft.body.trim().length > 0 ||
    draft.bodyHtml.trim().length > 0
  );
}

function sameEmail(a: string, b: string): boolean {
  return a.toLowerCase() === b.toLowerCase();
}

export function hasAddress(list: ComposeAddress[], address: ComposeAddress): boolean {
  return list.some((item) => sameEmail(item.email, address.email));
}

/**
 * Добавляет адреса из строки в поле черновика, пропуская дубликаты.
 * Возвращает новые адреса и список некорректных фрагментов.
 */
export function addRecipients(
  draft: ComposeDraft,
  field: RecipientField,
  input: string,
): RecipientParseResult {
  const parsed = parseRecipients(input);
  const added: ComposeAddress[] = [];
  for (const address of parsed.addresses) {
    if (!hasAddress(draft[field], address)) {
      draft[field].push(address);
      added.push(address);
    }
  }
  return { addresses: added, invalid: parsed.invalid };
}

export function removeRecipient(
  draft: ComposeDraft,
  field: RecipientField,
  index: number,
): void {
  if (index >= 0 && index < draft[field].length) draft[field].splice(index, 1);
}

export function formatAddress(address: ComposeAddress): string {
  return address.name ? `${address.name} <${address.email}>` : address.email;
}

/** Собирает отправляемое письмо; тело берётся из активного режима. */
export function toOutgoingMessage(
  draft: ComposeDraft,
  from: ComposeAddress | null,
): OutgoingMessage {
  return {
    from,
    to: draft.to.map((item) => ({ ...item })),
    cc: draft.cc.map((item) => ({ ...item })),
    bcc: draft.bcc.map((item) => ({ ...item })),
    subject: draft.subject,
    body:
      draft.bodyFormat === "text/html"
        ? { format: "text/html", content: draft.bodyHtml }
        : { format: "text/plain", content: draft.body },
    inReplyTo: normalizeMessageId(draft.inReplyTo ?? null),
    references: normalizeReferences(draft.references ?? []),
    replyToMessageId: draft.replyToMessageId ?? null,
    forwardMessageId: draft.forwardMessageId ?? null,
  };
}

export interface ComposeValidationErrors {
  from?: string;
  to?: string;
  cc?: string;
  bcc?: string;
}

/**
 * Правила будущей отправки: отправитель обязателен, «Кому» не пусто,
 * все адреса корректны. Возвращает имена полей с ошибками без текстов.
 */
export function composeValidationErrors(
  message: OutgoingMessage,
): ComposeValidationErrors {
  const errors: ComposeValidationErrors = {};
  if (!message.from || !isValidEmail(message.from.email)) errors.from = "from";
  if (message.to.length === 0) errors.to = "empty";
  else if (message.to.some((item) => !isValidEmail(item.email))) errors.to = "invalid";
  if (message.cc.some((item) => !isValidEmail(item.email))) errors.cc = "invalid";
  if (message.bcc.some((item) => !isValidEmail(item.email))) errors.bcc = "invalid";
  return errors;
}

/* ---------- Содержимое: режимы, конвертация, ссылки ---------- */

/**
 * Схемы ссылок, разрешённые в письме. Список закрытый: всё прочее
 * (javascript:, data:, vbscript:, file: и т. д.) отклоняется.
 */
const SAFE_URL_SCHEMES = new Set(["http:", "https:", "mailto:"]);

/** URL безопасен для вставки в письмо и предпросмотр. */
export function isSafeUrl(raw: string): boolean {
  const value = raw.trim();
  if (!value) return false;
  try {
    const url = new URL(value);
    return SAFE_URL_SCHEMES.has(url.protocol);
  } catch {
    return false;
  }
}

/**
 * Экранирует текст для вставки в HTML: `&<>"'` становятся сущностями,
 * переносы строк сохраняются как `\n` (абзацы добавляет конвертация).
 */
export function escapeHtml(text: string): string {
  return text
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

/** Абзацы plain text → HTML; текст экранируется, строки — `<br>`. */
export function textToHtmlParagraphs(text: string): string {
  const paragraphs = text
    .split(/\n{2,}/)
    .map((part) => part.trim())
    .filter((part) => part.length > 0);
  if (paragraphs.length === 0) return "";
  return paragraphs
    .map((part) => `<p>${escapeHtml(part).replace(/\n/g, "<br>")}</p>`)
    .join("");
}

/** HTML → plain text: блочные теги дают переносы, теги и сущности убираются. */
export function htmlToPlainText(html: string): string {
  const withBreaks = html
    .replace(/<style[\s\S]*?<\/style>/gi, "")
    .replace(/<script[\s\S]*?<\/script>/gi, "")
    .replace(/<\/(p|div|li|h[1-6]|tr|blockquote)>/gi, "\n")
    .replace(/<(br|hr)\s*\/?>/gi, "\n")
    .replace(/<li[^>]*>/gi, "• ");
  const withoutTags = withBreaks.replace(/<[^>]+>/g, "");
  const decoded = withoutTags
    .replace(/&nbsp;/gi, " ")
    .replace(/&amp;/gi, "&")
    .replace(/&lt;/gi, "<")
    .replace(/&gt;/gi, ">")
    .replace(/&quot;/gi, '"')
    .replace(/&#39;/gi, "'");
  return decoded
    .split("\n")
    .map((line) => line.replace(/[ \t]+/g, " ").trimEnd())
    .join("\n")
    .replace(/\n{3,}/g, "\n\n")
    .trim();
}
/** Есть ли в HTML видимый текст (без учёта тегов и пробелов). */
export function htmlHasContent(html: string): boolean {
  return htmlToPlainText(html).length > 0;
}

/**
 * Серая зона переключения: HTML содержит разметку форматирования (теги кроме
 * простых абзацев и переносов), которая будет потеряна в plain text.
 */
export function htmlDiffersFromText(html: string, text: string): boolean {
  if (!htmlHasContent(html)) return false;
  const hasMarkup = /<(?!\/?(p|br|div)\b)[a-z][^>]*>/i.test(html);
  return hasMarkup || htmlToPlainText(html).trim() !== text.trim();
}

/**
 * Каркас документа предпросмотра. Возвращается строка без скриптов: iframe
 * получает её через `srcdoc` с `sandbox` без `allow-scripts`, CSP проекта
 * не ослабляется.
 */
export function previewDocumentHtml(body: ComposeBody, subject: string): string {
  const content =
    body.format === "text/html"
      ? sanitizeOutgoingHtml(body.content)
      : `<p style="white-space: pre-wrap">${escapeHtml(body.content)}</p>`;
  return `<!DOCTYPE html>
<html><head><meta charset="utf-8"><style>
body { font: 13.5px/1.5 "Segoe UI", system-ui, sans-serif; color: #1c2333; margin: 12px; }
a { color: #2b5fd9; }
blockquote { margin: 0 0 0 12px; padding-left: 10px; border-left: 2px solid #c9d2e3; }
</style></head>
<body><h3>${escapeHtml(subject)}</h3>${content}</body></html>`;
}

/**
 * Убирает из исходящего HTML всё исполняемое и опасное: скрипты, обработчики
 * `on*`, `javascript:`/`data:`-ссылки, `iframe`/`object`/`embed`. Ссылки без
 * безопасной схемы превращаются в обычный текст.
 */
export function sanitizeOutgoingHtml(html: string): string {
  const withoutBlocks = html
    .replace(/<script[\s\S]*?<\/script>/gi, "")
    .replace(/<style[\s\S]*?<\/style>/gi, "")
    .replace(/<(iframe|object|embed|form|base|meta|link)\b[^>]*>[\s\S]*?<\/\1\s*>/gi, "")
    .replace(/<(iframe|object|embed|form|base|meta|link)\b[^>]*\/?>/gi, "");
  return withoutBlocks
    .replace(/\son\w+\s*=\s*("[^"]*"|'[^']*'|[^\s>]+)/gi, "")
    .replace(/href\s*=\s*("([^"]*)"|'([^']*)'|([^\s>]+))/gi, (_match, _group, dq, sq, bare) => {
      const url = (dq ?? sq ?? bare ?? "").trim();
      return isSafeUrl(url) ? `href="${escapeHtml(url)}"` : "";
    })
    .replace(/src\s*=\s*("[^"]*"|'[^']*'|[^\s>]+)/gi, "");
}

/* ---------- Черновики (Этап 6.4) ---------- */

import type { DraftContentInput, DraftView } from "./types";

/** Модель редактора → содержимое черновика для IPC `save_draft`. */
export function draftToContentInput(draft: ComposeDraft): DraftContentInput {
  return {
    to: draft.to.map((address) => ({ name: address.name, email: address.email })),
    cc: draft.cc.map((address) => ({ name: address.name, email: address.email })),
    bcc: draft.bcc.map((address) => ({ name: address.name, email: address.email })),
    subject: draft.subject,
    body: draft.body,
    bodyHtml: draft.bodyHtml,
    bodyFormat: draftFormatOf(draft.bodyFormat),
    inReplyTo: normalizeMessageId(draft.inReplyTo ?? null),
    references: normalizeReferences(draft.references ?? []),
  };
}

/** Сохранённый черновик → модель редактора с восстановлением формата. */
export function draftFromDraftView(view: DraftView): ComposeDraft {
  return {
    accountId: view.accountId,
    to: view.to.map((address) => ({ name: address.name, email: address.email })),
    cc: view.cc.map((address) => ({ name: address.name, email: address.email })),
    bcc: view.bcc.map((address) => ({ name: address.name, email: address.email })),
    subject: view.subject,
    body: view.body,
    bodyHtml: view.bodyHtml ?? "",
    bodyFormat: view.bodyFormat === "html" ? "text/html" : "text/plain",
    inReplyTo: view.inReplyTo ?? null,
    references: view.references ?? [],
  };
}

/* ---------- Вложения (Этап 6.5) ---------- */

/** Лимиты для быстрой проверки до IPC; окончательные значения — на backend. */
export const MAX_ATTACHMENT_BYTES = 15 * 1024 * 1024;
export const MAX_ATTACHMENT_TOTAL_BYTES = 20 * 1024 * 1024;
export const MAX_ATTACHMENTS_COUNT = 20;

/** Человекочитаемый размер: 0 Б, 512 Б, 1,5 КБ, 2,3 МБ. */
export function formatByteSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return "0 Б";
  if (bytes < 1024) return `${Math.round(bytes)} Б`;
  const units = ["КБ", "МБ", "ГБ"];
  let value = bytes / 1024;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  const text = value >= 10 ? value.toFixed(0) : value.toFixed(1).replace(".", ",");
  return `${text} ${units[unit]}`;
}

/** Расширение файла в верхнем регистре или MIME-тип, если расширения нет. */
export function attachmentTypeLabel(fileName: string, mimeType: string): string {
  const dot = fileName.lastIndexOf(".");
  const ext = dot > 0 && dot < fileName.length - 1 ? fileName.slice(dot + 1).toUpperCase() : "";
  if (ext && ext.length <= 10) return ext;
  return mimeType || "файл";
}

/** Суммарный размер вложений в байтах. */
export function attachmentsTotalSize(list: readonly { size: number }[]): number {
  return list.reduce((sum, item) => sum + item.size, 0);
}

/** Добавляет вложение в список без дубликатов по ID (дубликат заменяет старую запись). */
export function mergeAttachment<T extends { id: number }>(list: readonly T[], item: T): T[] {
  const rest = list.filter((existing) => existing.id !== item.id);
  return [...rest, item];
}

/* ---------- Выбор файлов через системный диалог (Этап 6.5) ---------- */

/** Файл, выбранный в системном окне (`pick_attachment_files`) до добавления в черновик. */
export interface PickedAttachment {
  fileName: string;
  size: number;
  /** Содержимое; `null` для файла больше лимита на одно вложение. */
  bytes: number[] | null;
}

export interface AttachmentCandidate {
  name: string;
  mimeType: string | null;
  size: number;
  bytes: Uint8Array | null;
}

export type AttachmentPickOutcome =
  | { status: "cancelled" }
  | { status: "failed"; error: string }
  | { status: "selected"; files: AttachmentCandidate[] };

function errorMessage(error: unknown): string {
  if (typeof error === "string" && error.trim() !== "") return error;
  if (error instanceof Error && error.message !== "") return error.message;
  if (typeof error === "object" && error !== null && "message" in error) {
    const message = (error as { message: unknown }).message;
    if (typeof message === "string" && message !== "") return message;
  }
  return "неизвестная ошибка";
}

/** Вызывает диалог выбора файлов; отмена и сбой различаются явно. */
export async function chooseAttachmentFiles(
  openDialog: () => Promise<readonly PickedAttachment[]>,
): Promise<AttachmentPickOutcome> {
  let picked: readonly PickedAttachment[];
  try {
    picked = await openDialog();
  } catch (error) {
    return { status: "failed", error: errorMessage(error) };
  }
  if (!Array.isArray(picked) || picked.length === 0) return { status: "cancelled" };
  return {
    status: "selected",
    files: picked.map((file) => ({
      name: file.fileName,
      mimeType: null,
      size: file.size,
      bytes: file.bytes === null ? null : Uint8Array.from(file.bytes),
    })),
  };
}

export type AttachmentImportError =
  | { kind: "tooMany"; count: number }
  | { kind: "tooLarge"; name: string; limitBytes: number }
  | { kind: "totalExceeded"; limitBytes: number }
  | { kind: "failed"; error: string };

export interface AttachmentImportResult<T> {
  added: T[];
  error: AttachmentImportError | null;
}

/** Проверяет лимиты и передаёт выбранные файлы в механизм добавления вложений. */
export async function importAttachmentCandidates<T>(
  candidates: readonly AttachmentCandidate[],
  existingCount: number,
  existingTotal: number,
  add: (fileName: string, mimeType: string | null, bytes: Uint8Array) => Promise<T>,
): Promise<AttachmentImportResult<T>> {
  const added: T[] = [];
  let count = existingCount;
  let total = existingTotal;
  let error: AttachmentImportError | null = null;
  for (const candidate of candidates) {
    if (count >= MAX_ATTACHMENTS_COUNT) {
      error = { kind: "tooMany", count: MAX_ATTACHMENTS_COUNT };
      break;
    }
    const bytes = candidate.bytes;
    if (candidate.size > MAX_ATTACHMENT_BYTES || bytes === null) {
      error = { kind: "tooLarge", name: candidate.name, limitBytes: MAX_ATTACHMENT_BYTES };
      continue;
    }
    if (total + candidate.size > MAX_ATTACHMENT_TOTAL_BYTES) {
      error = { kind: "totalExceeded", limitBytes: MAX_ATTACHMENT_TOTAL_BYTES };
      continue;
    }
    try {
      const saved = await add(candidate.name, candidate.mimeType, bytes);
      added.push(saved);
      count += 1;
      total += candidate.size;
    } catch (cause) {
      error = { kind: "failed", error: errorMessage(cause) };
    }
  }
  return { added, error };
}

/* ---------- Ответы и пересылка (Этап 6.6) ---------- */

export type ReplyMode = "reply" | "reply_all" | "forward";

export interface ReplyAccount {
  id: string;
  email: string;
  username?: string | null;
}

export interface ReplyAddress {
  name: string | null;
  email: string;
}

export interface ReplySource {
  /** Локальный id исходного письма (есть у MessageBodyView). */
  id?: number;
  from: ReplyAddress;
  to: ReplyAddress[];
  cc?: ReplyAddress[];
  subject: string;
  text: string;
  html_fragment?: string | null;
  rfc_message_id?: string | null;
  sent_at: string;
}

/** Message-ID строго в форме `<local@domain>` без пробелов и переводов строк. */
export function normalizeMessageId(value: string | null | undefined): string | null {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  if (trimmed.length < 5 || trimmed.length > 998) return null;
  if (!trimmed.startsWith("<") || !trimmed.endsWith(">")) return null;
  const inner = trimmed.slice(1, -1);
  if (!inner.includes("@")) return null;
  if (/[\s<>@\u0000-\u001f\u007f]/.test(inner.replace(/@/, ""))) return null;
  if ((inner.match(/@/g) ?? []).length !== 1) return null;
  return trimmed;
}

export function normalizeReferences(values: readonly string[] | null | undefined): string[] {
  const out: string[] = [];
  for (const value of values ?? []) {
    const id = normalizeMessageId(value);
    if (id && !out.some((existing) => existing.toLowerCase() === id.toLowerCase())) {
      out.push(id);
    }
  }
  return out;
}

/** Добавляет префикс темы (`Re:` / `Fwd:`), только если его ещё нет. */
export function withSubjectPrefix(subject: string, prefix: "Re:" | "Fwd:"): string {
  const trimmed = subject.trim();
  const pattern = prefix === "Re:" ? /^re\s*:/i : /^(fwd?|fw)\s*:/i;
  if (pattern.test(trimmed)) return trimmed;
  return trimmed ? `${prefix} ${trimmed}` : prefix;
}

function validRecipient(address: ReplyAddress | null | undefined): ComposeAddress | null {
  if (!address) return null;
  const email = (address.email ?? "").trim();
  if (!/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(email)) return null;
  const name = (address.name ?? "").trim();
  return { name: name === "" ? null : name, email };
}

function accountEmails(account: ReplyAccount): Set<string> {
  const set = new Set<string>([account.email.trim().toLowerCase()]);
  const username = (account.username ?? "").trim().toLowerCase();
  if (/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(username)) set.add(username);
  return set;
}



function formatReplyAddress(address: ReplyAddress): string {
  const name = (address.name ?? "").trim();
  return name ? `${name} <${address.email.trim()}>` : address.email.trim();
}

function quoteHeaderLine(source: ReplySource): string {
  const author = formatReplyAddress(source.from);
  const date = source.sent_at ? new Date(source.sent_at).toLocaleString("ru-RU") : "";
  return date ? `${date}, ${author} написал(а):` : `${author} написал(а):`;
}

/** Текстовая цитата ответа: каждая строка исходного письма с префиксом `> `. */
export function quotePlainText(source: ReplySource): string {
  const body = source.text.replace(/\r\n/g, "\n").replace(/\n+$/, "");
  const quoted = body
    .split("\n")
    .map((line) => (line.length > 0 ? `> ${line}` : ">"))
    .join("\n");
  return `\n\n${quoteHeaderLine(source)}\n${quoted}\n`;
}

/**
 * HTML-цитата ответа. Использует только санитизированный backend'ом фрагмент
 * (`html_fragment` из ammonia); служебные поля экранируются.
 */
export function quoteHtml(source: ReplySource): string {
  const header = `<p>${escapeHtml(quoteHeaderLine(source))}</p>`;
  const fragment = (source.html_fragment ?? "").trim();
  const body = fragment !== "" ? fragment : `<pre>${escapeHtml(source.text)}</pre>`;
  return `<blockquote>${header}${body}</blockquote>`;
}

function forwardHeader(source: ReplySource): string[] {
  const lines = [`От: ${formatReplyAddress(source.from)}`];
  if (source.sent_at) lines.push(`Дата: ${new Date(source.sent_at).toLocaleString("ru-RU")}`);
  const to = (source.to ?? []).map(formatReplyAddress).filter(Boolean);
  if (to.length > 0) lines.push(`Кому: ${to.join(", ")}`);
  const cc = (source.cc ?? []).map(formatReplyAddress).filter(Boolean);
  if (cc.length > 0) lines.push(`Копия: ${cc.join(", ")}`);
  if (source.subject) lines.push(`Тема: ${source.subject}`);
  return lines;
}

/** Текстовая версия пересылаемого блока с заголовком оригинала и содержимым. */
export function forwardPlainText(source: ReplySource): string {
  const header = forwardHeader(source).join("\n");
  const body = source.text.replace(/\r\n/g, "\n").replace(/\n+$/, "");
  return `\n\n---------- Пересланное сообщение ----------\n${header}\n\n${body}\n`;
}

/** HTML-версия пересылаемого блока; исходный HTML — только санитизированный фрагмент. */
export function forwardHtml(source: ReplySource): string {
  const header = forwardHeader(source).map((line) => escapeHtml(line)).join("<br>");
  const fragment = (source.html_fragment ?? "").trim();
  const body = fragment !== "" ? fragment : `<pre>${escapeHtml(source.text)}</pre>`;
  return `<p>---------- Пересланное сообщение ----------</p><p>${header}</p><blockquote>${body}</blockquote>`;
}

/** Собирает черновик Reply / Reply All / Forward из данных исходного письма. */
export function buildReplyDraft(
  mode: ReplyMode,
  source: ReplySource,
  account: ReplyAccount,
): ComposeDraft {
  const own = accountEmails(account);
  const seen = new Set<string>();
  const unique = (address: ComposeAddress | null): ComposeAddress | null => {
    if (!address) return null;
    const key = address.email.toLowerCase();
    if (seen.has(key)) return null;
    seen.add(key);
    return address;
  };

  let to: ComposeAddress[] = [];
  let cc: ComposeAddress[] = [];
  if (mode === "reply") {
    const from = validRecipient(source.from);
    if (from) to = [from];
  } else if (mode === "reply_all") {
    const from = validRecipient(source.from);
    if (from && !own.has(from.email.toLowerCase())) {
      const added = unique(from);
      if (added) to.push(added);
    }
    for (const address of source.to ?? []) {
      const valid = validRecipient(address);
      if (!valid || own.has(valid.email.toLowerCase())) continue;
      const added = unique(valid);
      if (added) to.push(added);
    }
    for (const address of source.cc ?? []) {
      const valid = validRecipient(address);
      if (!valid || own.has(valid.email.toLowerCase())) continue;
      const added = unique(valid);
      if (added) cc.push(added);
    }
  }

  const subject =
    mode === "forward"
      ? withSubjectPrefix(source.subject, "Fwd:")
      : withSubjectPrefix(source.subject, "Re:");
  const messageId = normalizeMessageId(source.rfc_message_id);
  const hasHtml = (source.html_fragment ?? "").trim() !== "";
  const textBody =
    mode === "forward" ? forwardPlainText(source) : quotePlainText(source);
  const htmlBody =
    mode === "forward" ? forwardHtml(source) : quoteHtml(source);
  const htmlText = textBody
    .split("\n")
    .map((line) => escapeHtml(line))
    .join("<br>");

  return {
    accountId: account.id,
    to,
    cc,
    bcc: [],
    subject,
    body: textBody,
    bodyHtml: hasHtml ? `<p></p>${htmlBody}` : htmlText,
    bodyFormat: hasHtml ? "text/html" : "text/plain",
    inReplyTo: mode === "forward" ? null : messageId,
    references: mode === "forward" ? [] : normalizeReferences(messageId ? [messageId] : []),
    replyToMessageId: mode === "forward" ? null : (source.id ?? null),
    forwardMessageId: mode === "forward" ? (source.id ?? null) : null,
  };
}
