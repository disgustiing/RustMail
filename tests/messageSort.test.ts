import assert from "node:assert/strict";
import { test } from "node:test";

import {
  DEFAULT_SORT,
  MESSAGE_SORTS,
  SORT_STORAGE_KEY,
  isMessageSort,
  loadSortMap,
  saveSortForFolder,
  sortForFolder,
} from "../src/lib/messageSort.ts";

function memoryStorage(initial: Record<string, string> = {}) {
  const data = new Map(Object.entries(initial));
  return {
    data,
    getItem(key: string) {
      return data.get(key) ?? null;
    },
    setItem(key: string, value: string) {
      data.set(key, value);
    },
  };
}

test("варианты сортировки не содержат дублей и по умолчанию — сначала новые", () => {
  const ids = MESSAGE_SORTS.map((option) => option.id);
  assert.equal(new Set(ids).size, ids.length);
  assert.equal(ids.length, 6);
  assert.equal(DEFAULT_SORT, "newest");
  assert.equal(sortForFolder({}, 8), "newest");
});

test("сортировка сохраняется отдельно для каждой папки", () => {
  const storage = memoryStorage();
  let map = loadSortMap(storage);
  map = saveSortForFolder(storage, map, 8, "unread_first");
  map = saveSortForFolder(storage, map, 3, "sender_az");

  assert.equal(sortForFolder(map, 8), "unread_first");
  assert.equal(sortForFolder(map, 3), "sender_az");
  assert.equal(sortForFolder(map, 99), "newest");

  // После «перезапуска» карта читается из хранилища.
  const restored = loadSortMap(storage);
  assert.equal(sortForFolder(restored, 8), "unread_first");
  assert.equal(sortForFolder(restored, 3), "sender_az");
  assert.ok(storage.data.has(SORT_STORAGE_KEY));
});

test("смена сортировки одной папки не меняет другие", () => {
  const storage = memoryStorage();
  let map = { "1": "oldest" as const, "2": "subject_az" as const };
  map = saveSortForFolder(storage, map, 2, "read_first") as typeof map;
  assert.equal(sortForFolder(map, 1), "oldest");
  assert.equal(sortForFolder(map, 2), "read_first");
});

test("повреждённые данные хранилища не ломают выборку", () => {
  assert.deepEqual(loadSortMap(memoryStorage({ [SORT_STORAGE_KEY]: "{not json" })), {});
  assert.deepEqual(loadSortMap(memoryStorage({ [SORT_STORAGE_KEY]: "[1,2]" })), {});
  const mixed = loadSortMap(
    memoryStorage({ [SORT_STORAGE_KEY]: JSON.stringify({ 1: "newest", 2: "bogus" }) }),
  );
  assert.deepEqual(mixed, { "1": "newest" });
  assert.equal(isMessageSort("bogus"), false);
});

test("работа без localStorage не падает", () => {
  const map = saveSortForFolder(null, {}, 5, "oldest");
  assert.equal(sortForFolder(map, 5), "oldest");
  assert.deepEqual(loadSortMap(null), {});
});
