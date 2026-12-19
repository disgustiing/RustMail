import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { t } from "../src/lib/i18n.ts";
import {
  canSendTestNotification,
  runTestNotification,
  type TestNotificationState,
} from "../src/lib/testNotification.ts";

test("успешный ответ IPC даёт состояние «отправлено»", async () => {
  let calls = 0;
  const state = await runTestNotification(async () => {
    calls += 1;
  }, String);
  assert.equal(calls, 1);
  assert.deepEqual(state, { status: "ok" });
  assert.equal(t("privacy.notifyTestSent"), "Запрос на уведомление отправлен Windows.");
});

test("ошибка Windows API отображается пользователю понятным текстом", async () => {
  const state = await runTestNotification(async () => {
    throw new Error("ToastNotification.Show: отказ");
  }, (error) => (error instanceof Error ? error.message : String(error)));
  assert.equal(state.status, "error");
  assert.equal(state.status === "error" ? state.error : "", "ToastNotification.Show: отказ");
  assert.equal(
    t("privacy.notifyTestError", { error: "ToastNotification.Show: отказ" }),
    "Не удалось отправить уведомление: ToastNotification.Show: отказ",
  );
});

test("во время отправки повторное нажатие блокируется", async () => {
  const sending: TestNotificationState = { status: "sending" };
  assert.equal(canSendTestNotification(sending), false);
  assert.equal(canSendTestNotification({ status: "idle" }), true);
  assert.equal(canSendTestNotification({ status: "ok" }), true);
  assert.equal(canSendTestNotification({ status: "error", error: "x" }), true);

  let resolveSend: () => void = () => {};
  let sends = 0;
  const pending = runTestNotification(
    () =>
      new Promise<void>((resolve) => {
        sends += 1;
        resolveSend = resolve;
      }),
    String,
  );
  let state: TestNotificationState = sending;
  if (canSendTestNotification(state)) state = { status: "sending" };
  // Второй клик, пока первый ещё не завершён, не запускает отправку.
  if (canSendTestNotification(state)) {
    state = await runTestNotification(async () => {
      sends += 1;
    }, String);
  }
  resolveSend();
  assert.deepEqual(await pending, { status: "ok" });
  assert.equal(sends, 1);
});

test("кнопка в настройках вызывает только тестовое уведомление и не трогает почту", () => {
  const component = readFileSync("src/lib/components/AccountManager.svelte", "utf8");
  const api = readFileSync("src/lib/api.ts", "utf8");
  assert.match(api, /invoke<void>\("send_test_notification"\)/);

  const handler = component.slice(
    component.indexOf("async function onTestNotification()"),
    component.indexOf("async function onTestNotification()") + 320,
  );
  assert.match(handler, /canSendTestNotification\(testNotify\)/);
  assert.match(handler, /testNotify = \{ status: "sending" \}/);
  assert.match(handler, /runTestNotification\(sendTestNotification/);
  for (const forbidden of [
    "refreshAccountMailboxes",
    "deleteAccount",
    "unread",
    "markRead",
    "saveDraft",
    "sendMessage",
    "loadMessages",
    "setAppSettings",
  ]) {
    assert.equal(handler.includes(forbidden), false, `обработчик не должен вызывать ${forbidden}`);
  }

  const buttonStart = component.indexOf('t("privacy.notifyTestButton")');
  assert.ok(buttonStart > 0);
  const button = component.slice(buttonStart - 400, buttonStart + 40);
  assert.match(button, /disabled=\{testNotify\.status === "sending"\}/);
});

test("локализация содержит тексты тестового уведомления", () => {
  assert.equal(t("privacy.notifyTestButton"), "Отправить тестовое уведомление");
  assert.match(t("privacy.notifyTestSent"), /^Запрос на уведомление отправлен Windows/);
  assert.doesNotMatch(t("privacy.notifyTestSent"), /показано/i);
  assert.match(t("privacy.notifyTestError", { error: "код" }), /\{error\}|код/);
});
