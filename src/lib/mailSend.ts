import { htmlHasContent, HTML_BODY_FORMAT, type OutgoingMessage } from "./compose";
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
  };
}

/** Есть ли в письме непустое содержимое в активном режиме редактора. */
export function hasBodyContent(message: OutgoingMessage): boolean {
  if (message.body.format === HTML_BODY_FORMAT) return htmlHasContent(message.body.content);
  return message.body.content.trim() !== "";
}

/** Можно ли отправлять письмо из этого аккаунта (SMTP сохранён). */
export function accountCanSend(account: { smtp: unknown } | null): boolean {
  return account !== null && account.smtp !== null && account.smtp !== undefined;
}
