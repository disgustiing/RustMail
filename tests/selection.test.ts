import assert from "node:assert/strict";
import { test } from "node:test";

import { bulkTarget, canSelectAllInFolder, selectionCount } from "../src/lib/selection.ts";

test("выбор загруженных считает только отмеченные загруженные письма", () => {
  const selected = new Set([1, 2, 3]);
  assert.equal(selectionCount(false, 549, selected), 3);
});

test("режим всей папки показывает реальное число писем папки, а не лимит 200", () => {
  const selected = new Set<number>();
  assert.equal(selectionCount(true, 549, selected), 549);
  assert.equal(bulkTarget(true, "trash"), "folder");
  assert.equal(bulkTarget(true, "seen"), "folder");
});

test("«Выбрать все в папке» доступно, только когда в папке есть ещё не загруженные", () => {
  assert.equal(canSelectAllInFolder(false, 549, 200), true);
  assert.equal(canSelectAllInFolder(false, 200, 200), false);
  assert.equal(canSelectAllInFolder(true, 549, 0), false);
  assert.equal(canSelectAllInFolder(false, 0, 0), false);
});

test("явный выбор отправляет id, «отметить все прочитанными» всегда идёт по папке", () => {
  assert.equal(bulkTarget(false, "trash"), "ids");
  assert.equal(bulkTarget(false, "seen"), "ids");
  assert.equal(bulkTarget(false, "allSeen"), "ids");
});
