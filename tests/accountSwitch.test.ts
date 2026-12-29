import assert from "node:assert/strict";
import { test } from "node:test";

import {
  accountDisplayName,
  accountProviderKey,
  isStaleAccountResponse,
  resolveActiveAccountId,
  switchAccountId,
} from "../src/lib/accountSwitch.ts";
import type { AccountView } from "../src/lib/types.ts";

function account(overrides: Partial<AccountView> & { id: string }): AccountView {
  return {
    email: `${overrides.id}@example.com`,
    displayName: `Аккаунт ${overrides.id}`,
    username: `${overrides.id}@example.com`,
    authKind: "password",
  backend: "imap",
  gmailPermission: "unknown",
    ...overrides,
  } as AccountView;
}

const personal = account({ id: "personal", email: "me@gmail.com", displayName: "Личный" });
const work = account({
  id: "work",
  email: "me@company.ru",
  displayName: "Рабочий",
  username: "me@company.ru",
  authKind: "oauth2",
  backend: "gmail_rest",
  gmailPermission: "unknown",
});

test("resolveActiveAccountId keeps current account and falls back to first", () => {
  assert.equal(resolveActiveAccountId([], null), null);
  assert.equal(resolveActiveAccountId([], "work"), null);
  assert.equal(resolveActiveAccountId([personal], null), "personal");
  assert.equal(resolveActiveAccountId([personal], "work"), "personal");
  assert.equal(resolveActiveAccountId([personal, work], "work"), "work");
  assert.equal(resolveActiveAccountId([personal, work], null), "personal");
});

test("switchAccountId switches between two accounts without touching the list", () => {
  const accounts = [personal, work];
  assert.equal(switchAccountId(accounts, "personal", "work"), "work");
  assert.equal(switchAccountId(accounts, "work", "personal"), "personal");
  assert.equal(switchAccountId(accounts, "personal", "personal"), "personal");
  assert.equal(switchAccountId(accounts, "personal", "missing"), "personal");
  assert.deepEqual(
    accounts.map((item) => item.id),
    ["personal", "work"],
  );
});

test("after active account removal the remaining account becomes active or none", () => {
  assert.equal(resolveActiveAccountId([work], "personal"), "work");
  assert.equal(resolveActiveAccountId([], "work"), null);
});

test("account menu shows name, email and provider for any account kind", () => {
  assert.equal(accountDisplayName(personal), "Личный");
  assert.equal(accountDisplayName(account({ id: "x", displayName: "  " })), "x@example.com");
  assert.equal(accountProviderKey(personal), "accounts.providerImap");
  assert.equal(accountProviderKey(work), "accounts.providerGoogle");
});

test("late response from previous account is stale after switch", () => {
  const before = { accountId: "personal", seq: 3 };
  const after = { accountId: "work", seq: 3 };
  assert.equal(isStaleAccountResponse(before, after), true);
  assert.equal(isStaleAccountResponse(after, after), false);
  assert.equal(
    isStaleAccountResponse({ accountId: "work", seq: 3 }, { accountId: "work", seq: 4 }),
    true,
  );
});
