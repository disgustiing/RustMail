import assert from "node:assert/strict";
import { test } from "node:test";

import { archiveActionState } from "../src/lib/archiveAction.ts";
import {
  DEFAULT_FILTER,
  FILTER_PREF_NAME,
  MESSAGE_FILTERS,
  isFilterChange,
  isMessageFilter,
  loadMessageFilter,
  saveMessageFilter,
} from "../src/lib/messageFilter.ts";
import { appendPage, canLoadMore, isStaleResponse } from "../src/lib/messagePaging.ts";
import type { MessageView } from "../src/lib/types.ts";

function message(id: number, isUnread = false): MessageView {
  return {
    id,
    folder_id: 8,
    from: { name: "Алиса", email: "alice@example.com" },
    subject: `Тема ${id}`,
    snippet: "",
    sent_at: "2026-01-01T00:00:00Z",
    is_unread: isUnread,
    has_attachments: false,
    has_remote_content: false,
  };
}

test("догрузка добавляет следующую страницу в конец без дублей", () => {
  const page1 = [1, 2, 3].map((id) => message(id));
  const page2 = [3, 4, 5].map((id) => message(id));
  const merged = appendPage(page1, page2);
  assert.deepEqual(
    merged.map((item) => item.id),
    [1, 2, 3, 4, 5],
  );
});

test("дубли внутри одной страницы тоже отбрасываются", () => {
  const merged = appendPage([message(1)], [message(2), message(2), message(3)]);
  assert.deepEqual(
    merged.map((item) => item.id),
    [1, 2, 3],
  );
});

test("следующая страница запрашивается только при наличии курсора и без активной загрузки", () => {
  assert.equal(canLoadMore(true, false, false), true);
  assert.equal(canLoadMore(false, false, false), false);
  assert.equal(canLoadMore(true, true, false), false);
  assert.equal(canLoadMore(true, false, true), false);
});

test("ответы устаревшего запроса отбрасываются при смене папки или сортировки", () => {
  assert.equal(isStaleResponse(1, 2), true);
  assert.equal(isStaleResponse(2, 2), false);
});

test("кнопка архивации доступна в обычных папках и скрыта в корзине, спаме и архиве", () => {
  for (const role of ["inbox", "sent", "custom", "drafts", "all"] as const) {
    const state = archiveActionState(role, true);
    assert.deepEqual(state, { eligible: true, available: true, missingHint: false }, role);
  }
  for (const role of ["trash", "spam", "archive"] as const) {
    const state = archiveActionState(role, true);
    assert.deepEqual(state, { eligible: false, available: false, missingHint: false }, role);
    assert.equal(archiveActionState(role, false).eligible, false, role);
  }
});

test("без архивной папки интерфейс показывает понятное сообщение вместо кнопки", () => {
  assert.deepEqual(archiveActionState("inbox", false), {
    eligible: true,
    available: false,
    missingHint: true,
  });
  assert.equal(archiveActionState("sent", false).missingHint, true);
  assert.equal(archiveActionState("archive", false).missingHint, false);
  assert.equal(archiveActionState("trash", false).missingHint, false);
  assert.equal(archiveActionState("spam", false).missingHint, false);
});

test("фильтр списка содержит пять вариантов без дублей и по умолчанию — все письма", () => {
  const ids = MESSAGE_FILTERS.map((option) => option.id);
  assert.equal(new Set(ids).size, ids.length);
  assert.deepEqual(ids, [
    "all",
    "unread",
    "read",
    "with_attachments",
    "without_attachments",
  ]);
  assert.equal(DEFAULT_FILTER, "all");
  assert.equal(isMessageFilter("with_attachments"), true);
  assert.equal(isMessageFilter("bogus"), false);
});

test("фильтр сохраняется в предпочтениях и устойчив к повреждённым данным", () => {
  const data = new Map<string, string>();
  const storage = {
    getItem: (name: string) => data.get(name) ?? null,
    setItem: (name: string, value: string) => void data.set(name, value),
  };
  assert.equal(loadMessageFilter(storage), "all");
  assert.equal(saveMessageFilter(storage, "with_attachments"), "with_attachments");
  assert.equal(data.get(FILTER_PREF_NAME), "with_attachments");
  assert.equal(loadMessageFilter(storage), "with_attachments");
  data.set(FILTER_PREF_NAME, "{broken");
  assert.equal(loadMessageFilter(storage), "all");
  assert.equal(loadMessageFilter(null), "all");
  assert.equal(saveMessageFilter(null, "unread"), "unread");
});

test("смена фильтра запускает сброс курсора и выделения", () => {
  assert.equal(isFilterChange("all", "with_attachments"), true);
  assert.equal(isFilterChange("unread", "read"), true);
  assert.equal(isFilterChange("with_attachments", "with_attachments"), false);
  assert.equal(isFilterChange("all", "bogus" as never), false);
});
