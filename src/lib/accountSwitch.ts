import type { AccountView } from "./types";

export function accountDisplayName(account: AccountView): string {
  const displayName = account.displayName?.trim();
  return displayName || account.username || account.email;
}

export function accountProviderKey(
  account: AccountView,
): "accounts.providerGoogle" | "accounts.providerImap" {
  return account.authKind === "oauth2" ? "accounts.providerGoogle" : "accounts.providerImap";
}

/** Возвращает текущий активный аккаунт, если он ещё существует, иначе первый оставшийся. */
export function resolveActiveAccountId(
  accounts: readonly Pick<AccountView, "id">[],
  currentId: string | null,
): string | null {
  if (currentId !== null && accounts.some((account) => account.id === currentId)) {
    return currentId;
  }
  return accounts[0]?.id ?? null;
}

/** Идентификатор аккаунта, на который переключаемся; null, если цель недоступна. */
export function switchAccountId(
  accounts: readonly Pick<AccountView, "id">[],
  currentId: string | null,
  targetId: string,
): string | null {
  if (!accounts.some((account) => account.id === targetId)) return currentId;
  return targetId === currentId ? currentId : targetId;
}

/** Ответ запроса устарел, если сменился аккаунт или номер запроса. */
export function isStaleAccountResponse(
  request: { accountId: string | null; seq: number },
  current: { accountId: string | null; seq: number },
): boolean {
  return request.accountId !== current.accountId || request.seq !== current.seq;
}
