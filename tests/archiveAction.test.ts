import assert from "node:assert/strict";
import { test } from "node:test";

import {
  archiveActionState,
  deleteActionState,
  unarchiveActionState,
  viewerActionBusy,
} from "../src/lib/archiveAction.ts";
import { bulkTarget } from "../src/lib/selection.ts";

test("в папке «Архив» показывается разархивация, а «В архив» скрыта", () => {
  assert.equal(archiveActionState("archive", true).eligible, false);
  assert.equal(archiveActionState("archive", true).available, false);
  assert.equal(archiveActionState("archive", true).missingHint, false);
  assert.deepEqual(unarchiveActionState("archive", true), {
    eligible: true,
    available: true,
    missingHint: false,
  });
});

test("во «Входящих» кнопки разархивации нет, «В архив» доступна", () => {
  assert.equal(unarchiveActionState("inbox", true).eligible, false);
  assert.equal(unarchiveActionState("inbox", true).available, false);
  assert.equal(unarchiveActionState("inbox", true).missingHint, false);
  assert.equal(archiveActionState("inbox", true).available, true);
});

test("в корзине и спаме нет ни архивации, ни разархивации", () => {
  for (const role of ["trash", "spam"] as const) {
    assert.equal(archiveActionState(role, true).eligible, false);
    assert.equal(unarchiveActionState(role, true).eligible, false);
  }
});

test("разархивация без папки «Входящие» показывает подсказку, а не кнопку", () => {
  assert.deepEqual(unarchiveActionState("archive", false), {
    eligible: true,
    available: false,
    missingHint: true,
  });
});

test("разархивация поддерживает массовый режим всей папки и явный список", () => {
  assert.equal(bulkTarget(true, "unarchive"), "folder");
  assert.equal(bulkTarget(false, "unarchive"), "ids");
});

test("«Удалить» доступна в обычных папках с корзиной и переносит в корзину", () => {
  assert.deepEqual(deleteActionState("inbox", true), {
    eligible: true,
    available: true,
    missingHint: false,
  });
  assert.equal(deleteActionState("sent", true).available, true);
});

test("«Удалить» скрыта в корзине и черновиках, но доступна в спаме и архиве", () => {
  for (const role of ["trash", "drafts"] as const) {
    assert.equal(deleteActionState(role, true).eligible, false, role);
  }
  assert.equal(deleteActionState(null, true).eligible, false);
  for (const role of ["spam", "archive"] as const) {
    assert.equal(deleteActionState(role, true).available, true, role);
  }
});

test("«Удалить» без папки «Корзина» показывает подсказку, а не кнопку", () => {
  assert.deepEqual(deleteActionState("inbox", false), {
    eligible: true,
    available: false,
    missingHint: true,
  });
});

test("во время удаления состояние выполнения только у кнопки «Удалить»", () => {
  assert.equal(viewerActionBusy("trash", "trash"), true);
  assert.equal(viewerActionBusy("trash", "archive"), false);
  assert.equal(viewerActionBusy("trash", "unarchive"), false);
});

test("во время архивации состояние выполнения только у кнопки «В архив»", () => {
  assert.equal(viewerActionBusy("archive", "archive"), true);
  assert.equal(viewerActionBusy("archive", "trash"), false);
  assert.equal(viewerActionBusy("archive", "unarchive"), false);
});

test("чужая массовая операция не зажигает кнопки панели письма", () => {
  for (const kind of ["seen", "allSeen", "restore", "deleteForever", "unarchive"] as const) {
    assert.equal(viewerActionBusy(kind, "trash"), false, kind);
    assert.equal(viewerActionBusy(kind, "archive"), false, kind);
  }
});

test("после успеха или ошибки состояния выполнения сбрасываются", () => {
  for (const kind of ["archive", "trash", "unarchive"] as const) {
    assert.equal(viewerActionBusy(null, kind), false, kind);
  }
});
