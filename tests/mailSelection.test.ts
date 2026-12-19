import assert from "node:assert/strict";
import { test } from "node:test";

import { selectionAfterListLoad } from "../src/lib/mailSelection.ts";

const page = [{ id: 10 }, { id: 20 }, { id: 30 }];

test("после начальной загрузки списка письмо не выбрано автоматически", () => {
  assert.equal(selectionAfterListLoad(null, page), null);
});

test("при переключении папок выбор сбрасывается и первое письмо не открывается", () => {
  const afterFolderSwitch = selectionAfterListLoad(null, [{ id: 101 }, { id: 102 }]);
  assert.equal(afterFolderSwitch, null);
});

test("явно выбранное письмо сохраняется, если осталось в списке", () => {
  assert.equal(selectionAfterListLoad(20, page), 20);
});

test("исчезнувшее из списка выбранное письмо не заменяется первым", () => {
  assert.equal(selectionAfterListLoad(99, page), null);
});

test("ручной клик задаёт выбор, который открывает письмо", () => {
  const selected = 20;
  assert.equal(selectionAfterListLoad(selected, page), selected);
});

test("пустой список не выбирает письмо", () => {
  assert.equal(selectionAfterListLoad(null, []), null);
  assert.equal(selectionAfterListLoad(20, []), null);
});
