export type MessageSort =
  | "newest"
  | "oldest"
  | "unread_first"
  | "read_first"
  | "sender_az"
  | "subject_az";

export const DEFAULT_SORT: MessageSort = "newest";

/**
 * Варианты порядка писем. «Сначала новые» и «По дате: новые → старые» — один
 * режим, как и «Сначала старые» / «старые → новые», поэтому дублей нет.
 */
export const MESSAGE_SORTS = [
  { id: "newest", labelKey: "sort.newest" },
  { id: "oldest", labelKey: "sort.oldest" },
  { id: "unread_first", labelKey: "sort.unreadFirst" },
  { id: "read_first", labelKey: "sort.readFirst" },
  { id: "sender_az", labelKey: "sort.senderAz" },
  { id: "subject_az", labelKey: "sort.subjectAz" },
] as const satisfies readonly { id: MessageSort; labelKey: string }[];

export const SORT_STORAGE_KEY = "rustmail.messageSort.v1";

type StorageLike = Pick<Storage, "getItem" | "setItem">;

export function isMessageSort(value: unknown): value is MessageSort {
  return MESSAGE_SORTS.some((option) => option.id === value);
}

/** Карта «папка → сортировка» из localStorage; повреждённые данные игнорируются. */
export function loadSortMap(storage: StorageLike | null): Record<string, MessageSort> {
  if (!storage) return {};
  try {
    const raw = storage.getItem(SORT_STORAGE_KEY);
    if (!raw) return {};
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return {};
    const map: Record<string, MessageSort> = {};
    for (const [folderId, value] of Object.entries(parsed as Record<string, unknown>)) {
      if (isMessageSort(value)) map[folderId] = value;
    }
    return map;
  } catch {
    return {};
  }
}

export function sortForFolder(
  map: Readonly<Record<string, MessageSort>>,
  folderId: number | null,
): MessageSort {
  if (folderId === null) return DEFAULT_SORT;
  return map[String(folderId)] ?? DEFAULT_SORT;
}

/** Сохраняет сортировку выбранной папки, не затрагивая остальные папки. */
export function saveSortForFolder(
  storage: StorageLike | null,
  map: Readonly<Record<string, MessageSort>>,
  folderId: number,
  sort: MessageSort,
): Record<string, MessageSort> {
  const next = { ...map, [String(folderId)]: sort };
  if (storage) {
    try {
      storage.setItem(SORT_STORAGE_KEY, JSON.stringify(next));
    } catch {
      // Хранилище недоступно — сортировка остаётся в памяти сессии.
    }
  }
  return next;
}
