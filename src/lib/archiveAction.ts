import type { MailboxRole } from "./types";

export interface ArchiveActionState {
  /** Кнопка вообще уместна в этой папке (не корзина, не спам, не архив). */
  eligible: boolean;
  /** Кнопка «В архив» видима и работоспособна. */
  available: boolean;
  /** Нужно показать сообщение об отсутствии архива вместо кнопки. */
  missingHint: boolean;
}

export interface UnarchiveActionState {
  /** Кнопка «Вернуть во входящие» уместна (папка — архив). */
  eligible: boolean;
  /** Папка «Входящие» найдена: кнопка работоспособна. */
  available: boolean;
  /** Сообщение об отсутствии входящих вместо кнопки. */
  missingHint: boolean;
}

/** Операции панели действий открытого письма. */
export type ViewerActionKind =
  | "archive"
  | "unarchive"
  | "trash"
  | "unread"
  | "spam"
  | "restore";

/**
 * Занята ли конкретная кнопка панели письма. Состояние выполнения получает
 * только запущенная операция; любая другая блокирует действия (защита от
 * параллельных операций), но не показывает на кнопке индикатор выполнения.
 */
export function viewerActionBusy(
  current: string | null,
  kind: ViewerActionKind,
): boolean {
  return current === kind;
}

/** Правила видимости архивации для текущей папки. */
export function archiveActionState(
  role: MailboxRole | null | undefined,
  hasArchiveFolder: boolean,
): ArchiveActionState {
  const eligible =
    role !== null &&
    role !== undefined &&
    role !== "trash" &&
    role !== "spam" &&
    role !== "archive";
  if (!eligible) {
    return { eligible: false, available: false, missingHint: false };
  }
  return hasArchiveFolder
    ? { eligible: true, available: true, missingHint: false }
    : { eligible: true, available: false, missingHint: true };
}

/**
 * Правила видимости обычного «Удалить» (перемещение в корзину) рядом с
 * «В архив». В корзине действие заменяют восстановление и удаление навсегда,
 * в папке черновиков — отдельный список черновиков.
 */
export function deleteActionState(
  role: MailboxRole | null | undefined,
  hasTrashFolder: boolean,
): ArchiveActionState {
  const eligible =
    role !== null && role !== undefined && role !== "trash" && role !== "drafts";
  if (!eligible) {
    return { eligible: false, available: false, missingHint: false };
  }
  return hasTrashFolder
    ? { eligible: true, available: true, missingHint: false }
    : { eligible: true, available: false, missingHint: true };
}

/**
 * Правила видимости разархивации. Это отдельная операция, не связанная с
 * восстановлением из корзины: перемещает письма из архива во «Входящие».
 */
export function unarchiveActionState(
  role: MailboxRole | null | undefined,
  hasInboxFolder: boolean,
): UnarchiveActionState {
  const eligible = role === "archive";
  if (!eligible) {
    return { eligible: false, available: false, missingHint: false };
  }
  return hasInboxFolder
    ? { eligible: true, available: true, missingHint: false }
    : { eligible: true, available: false, missingHint: true };
}
