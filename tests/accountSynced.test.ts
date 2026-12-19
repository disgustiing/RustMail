import assert from "node:assert/strict";
import { test } from "node:test";

import { handleAccountSynced } from "../src/lib/accountSynced.ts";

interface FolderState {
  id: number;
  role: string;
  unreadCount: number;
}

/** Подмена backend: папки аккаунта и счётчики непрочитанных, как их отдаёт listAccounts. */
function createBackend(initialUnread: number) {
  const state = {
    inboxUnread: initialUnread,
    listCalls: 0,
  };
  return {
    state,
    /** Фоновая синхронизация сохранила одно новое непрочитанное письмо. */
    storeNewUnread: () => {
      state.inboxUnread += 1;
    },
    listAccounts: async () => {
      state.listCalls += 1;
      return [
        {
          id: "acc-1",
          mailboxes: [
            { id: 1, role: "inbox", unreadCount: state.inboxUnread },
          ] as FolderState[],
        },
      ];
    },
  };
}

test("after background sync with one new unread message sidebar gets updated Inbox counter", async () => {
  const backend = createBackend(0);
  let accounts = await backend.listAccounts();
  const unreadOfInbox = () =>
    accounts[0].mailboxes.find((mailbox) => mailbox.role === "inbox")?.unreadCount ?? 0;
  assert.equal(unreadOfInbox(), 0);

  backend.storeNewUnread();
  const pending = handleAccountSynced(
    { accountId: "acc-1" },
    {
      isDestroyed: () => false,
      activeAccountId: () => "acc-1",
      reloadAccounts: async () => {
        accounts = await backend.listAccounts();
      },
      inDraftsFolder: () => false,
      reloadDrafts: () => {},
      onError: (error) => {
        throw error;
      },
    },
  );
  assert.ok(pending, "событие account-synced должно обновить активный аккаунт");
  await pending;
  assert.equal(unreadOfInbox(), 1);
  assert.equal(backend.state.listCalls, 2, "аккаунты перечитаны после события");
});

test("account-synced for another account or after destroy does not reload", async () => {
  const backend = createBackend(0);
  backend.storeNewUnread();
  let reloads = 0;
  const ui = {
    isDestroyed: () => false,
    activeAccountId: () => "acc-1",
    reloadAccounts: async () => {
      reloads += 1;
    },
    inDraftsFolder: () => false,
    reloadDrafts: () => {},
    onError: () => {},
  };
  assert.equal(handleAccountSynced({ accountId: "acc-2" }, ui), null);
  assert.equal(
    handleAccountSynced(
      { accountId: "acc-1" },
      { ...ui, isDestroyed: () => true },
    ),
    null,
  );
  assert.equal(reloads, 0);
});

test("account-synced reloads drafts only in drafts folder and reports reload errors", async () => {
  let drafts = 0;
  await handleAccountSynced(
    { accountId: "acc-1" },
    {
      isDestroyed: () => false,
      activeAccountId: () => "acc-1",
      reloadAccounts: async () => {},
      inDraftsFolder: () => true,
      reloadDrafts: () => {
        drafts += 1;
      },
      onError: () => {},
    },
  );
  assert.equal(drafts, 1);

  let reported: unknown = null;
  const failure = new Error("listAccounts failed");
  await handleAccountSynced(
    { accountId: "acc-1" },
    {
      isDestroyed: () => false,
      activeAccountId: () => "acc-1",
      reloadAccounts: async () => {
        throw failure;
      },
      inDraftsFolder: () => false,
      reloadDrafts: () => {},
      onError: (error) => {
        reported = error;
      },
    },
  );
  assert.equal(reported, failure);
});
