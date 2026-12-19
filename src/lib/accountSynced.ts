import type { AccountSyncedEvent } from "./types";

export interface AccountSyncedUi {
  isDestroyed(): boolean;
  activeAccountId(): string | null;
  reloadAccounts(keepSelected: boolean): Promise<void>;
  inDraftsFolder(): boolean;
  reloadDrafts(): void;
  onError(error: unknown): void;
}

/** Перечитывает папки и счётчики активного аккаунта после события `account-synced`. */
export function handleAccountSynced(
  event: AccountSyncedEvent,
  ui: AccountSyncedUi,
): Promise<void> | null {
  if (ui.isDestroyed() || event.accountId !== ui.activeAccountId()) return null;
  return ui.reloadAccounts(true).then(
    () => {
      if (ui.inDraftsFolder()) ui.reloadDrafts();
    },
    (error) => {
      if (!ui.isDestroyed()) ui.onError(error);
    },
  );
}
