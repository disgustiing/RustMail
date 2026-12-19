import type { MessageView } from "./types";

export interface MessagePage {
  messages: MessageView[];
  next_cursor: string | null;
}

/** Признак, что ответ устарел: папка/сортировка сменились или ушёл новый запрос. */
export function isStaleResponse(seq: number, currentSeq: number): boolean {
  return seq !== currentSeq;
}

/** Можно ли запрашивать следующую порцию. */
export function canLoadMore(
  hasCursor: boolean,
  loadingFirst: boolean,
  loadingMore: boolean,
): boolean {
  return hasCursor && !loadingFirst && !loadingMore;
}

/**
 * Добавляет страницу к уже загруженным письмам, отбрасывая дубли по id.
 * Порядок сохраняется: новые письма дописываются в конец.
 */
export function appendPage(existing: MessageView[], incoming: MessageView[]): MessageView[] {
  const seen = new Set(existing.map((message) => message.id));
  const merged = [...existing];
  for (const message of incoming) {
    if (seen.has(message.id)) continue;
    seen.add(message.id);
    merged.push(message);
  }
  return merged;
}
