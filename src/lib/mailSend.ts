import { htmlHasContent, HTML_BODY_FORMAT, type OutgoingMessage } from "./compose.ts";
import type { OutgoingInput } from "./types";

/** Преобразует проверенную модель письма во вход IPC `send_message`. */
export function toOutgoingInput(message: OutgoingMessage, accountId: string): OutgoingInput {
  const isHtml = message.body.format === HTML_BODY_FORMAT;
  return {
    accountId,
    fromEmail: message.from?.email ?? "",
    fromName: message.from?.name ?? null,
    to: message.to.map((address) => address.email),
    cc: message.cc.map((address) => address.email),
    bcc: message.bcc.map((address) => address.email),
    subject: message.subject,
    text: isHtml ? null : message.body.content,
    html: isHtml ? message.body.content : null,
    inReplyTo: message.inReplyTo,
    references: message.references,
    replyToMessageId: message.replyToMessageId ?? null,
    forwardMessageId: message.forwardMessageId ?? null,
  };
}

/** Есть ли в письме непустое содержимое в активном режиме редактора. */
export function hasBodyContent(message: OutgoingMessage): boolean {
  if (message.body.format === HTML_BODY_FORMAT) return htmlHasContent(message.body.content);
  return message.body.content.trim() !== "";
}

/** Gmail-аккаунт с подтверждённым gmail.modify (отправка и черновики). */
export function gmailCanWrite(account: {
  backend?: string;
  gmailPermission?: string;
} | null): boolean {
  return (
    account !== null &&
    account.backend === "gmail_rest" &&
    account.gmailPermission === "read_write"
  );
}

/** Можно ли отправлять письмо: SMTP сохранён или Gmail write подтверждён. */
export function accountCanSend(account: {
  smtp: unknown;
  backend?: string;
  gmailPermission?: string;
} | null): boolean {
  if (account === null) return false;
  if (account.smtp !== null && account.smtp !== undefined) return true;
  return gmailCanWrite(account);
}

/** Неопределённый результат требует отдельного осознанного действия перед новой попыткой. */
export function canAttemptSend(kind: "idle" | "sending" | "sent" | "indeterminate" | "error"): boolean {
  return kind === "idle" || kind === "error";
}
