import assert from "node:assert/strict";
import { test } from "node:test";

import {
  DEFAULT_COLUMNS,
  LIST_MAX,
  LIST_MIN,
  SIDEBAR_MAX,
  SIDEBAR_MIN,
  VIEWER_MIN,
  clampColumns,
  isDefaultColumns,
  loadColumns,
  resizeColumns,
  saveColumns,
} from "../src/lib/columnLayout.ts";

test("границы колонок соблюдаются при перетаскивании", () => {
  const narrow = resizeColumns("sidebar", DEFAULT_COLUMNS, -1000, 1280);
  assert.equal(narrow.sidebar, SIDEBAR_MIN);

  const wide = resizeColumns("list", DEFAULT_COLUMNS, 5000, 1920);
  assert.equal(wide.list, LIST_MAX);

  const sidebarWide = resizeColumns("sidebar", DEFAULT_COLUMNS, 5000, 1920);
  assert.equal(sidebarWide.sidebar, SIDEBAR_MAX);
});

test("просмотр письма сохраняет минимальную ширину за счёт соседних колонок", () => {
  // В окне 900 панель папок не может занять больше 900 - 240 - 320 = 340,
  // иначе список и просмотр перестанут помещаться
  const clamped = clampColumns({ sidebar: 380, list: 600 }, 900);
  assert.equal(clamped.sidebar, 340);
  assert.equal(clamped.list, LIST_MIN);
  assert.equal(clamped.sidebar + clamped.list + VIEWER_MIN, 900);

  // Окно уже, чем минимумы: список не опускается ниже LIST_MIN
  const tiny = clampColumns({ sidebar: 400, list: 600 }, 600);
  assert.ok(tiny.list >= LIST_MIN);
  assert.ok(tiny.sidebar >= SIDEBAR_MIN);
  assert.ok(tiny.sidebar + tiny.list + VIEWER_MIN <= 600 + VIEWER_MIN);
});

test("раскладка сохраняется и читается из хранилища, битые данные — значения по умолчанию", () => {
  const store = new Map<string, string>();
  const storage = {
    getItem: (key: string) => store.get(key) ?? null,
    setItem: (key: string, value: string) => void store.set(key, value),
  };

  assert.deepEqual(loadColumns(storage), DEFAULT_COLUMNS);
  const custom = { sidebar: 300, list: 480 };
  saveColumns(storage, custom);
  assert.deepEqual(loadColumns(storage), custom);
  assert.equal(isDefaultColumns(loadColumns(storage)), false);

  store.set("rustmail.columns.v1", "{не json");
  assert.deepEqual(loadColumns(storage), DEFAULT_COLUMNS);
  store.set("rustmail.columns.v1", JSON.stringify({ sidebar: "x", list: -5 }));
  assert.deepEqual(loadColumns(storage), DEFAULT_COLUMNS);
});
