export type MessageFilter =
  | "all"
  | "unread"
  | "read"
  | "with_attachments"
  | "without_attachments";

export const DEFAULT_FILTER: MessageFilter = "all";

/** Фильтры списка писем; семантика «с вложениями» совпадает со скрепкой. */
export const MESSAGE_FILTERS = [
  { id: "all", labelKey: "filter.all" },
  { id: "unread", labelKey: "filter.unread" },
  { id: "read", labelKey: "filter.read" },
  { id: "with_attachments", labelKey: "filter.withAttachments" },
  { id: "without_attachments", labelKey: "filter.withoutAttachments" },
] as const satisfies readonly { id: MessageFilter; labelKey: string }[];

export const FILTER_PREF_NAME = "rustmail.messageFilter.v1";

type StorageLike = Pick<Storage, "getItem" | "setItem">;

export function isMessageFilter(value: unknown): value is MessageFilter {
  return MESSAGE_FILTERS.some((option) => option.id === value);
}

/** Смена фильтра требует сброса курсора и выделения писем. */
export function isFilterChange(previous: MessageFilter, next: MessageFilter): boolean {
  return isMessageFilter(previous) && isMessageFilter(next) && previous !== next;
}

export function loadMessageFilter(storage: StorageLike | null): MessageFilter {
  if (!storage) return DEFAULT_FILTER;
  try {
    const raw = storage.getItem(FILTER_PREF_NAME);
    return isMessageFilter(raw) ? raw : DEFAULT_FILTER;
  } catch {
    return DEFAULT_FILTER;
  }
}

export function saveMessageFilter(
  storage: StorageLike | null,
  filter: MessageFilter,
): MessageFilter {
  if (storage) {
    try {
      storage.setItem(FILTER_PREF_NAME, filter);
    } catch {
      // Хранилище недоступно — фильтр остаётся в памяти сессии.
    }
  }
  return filter;
}
