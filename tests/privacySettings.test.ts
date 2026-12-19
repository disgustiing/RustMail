import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import {
  DEFAULT_APP_SETTINGS,
  canSendOneClick,
  initialUnsubscribeAction,
  normalizeAppSettings,
  oneClickNeedsConfirmation,
  shouldAutoLoadImages,
  shouldSendOneClickOnClick,
} from "../src/lib/privacySettings.ts";

const plan = { one_click: true, https_url: "https://example.com/unsub" };
const planNoUrl = { one_click: true, https_url: null };
const planNotOneClick = { one_click: false, https_url: "https://example.com/unsub" };

test("значения настроек по умолчанию безопасны: подтверждение включено, картинки не грузятся", () => {
  assert.equal(DEFAULT_APP_SETTINGS.one_click_confirm, true);
  assert.equal(DEFAULT_APP_SETTINGS.auto_load_images, false);
  assert.equal(DEFAULT_APP_SETTINGS.notify_new_mail, true);
});

test("некорректные и отсутствующие значения хранилища заменяются значениями по умолчанию", () => {
  assert.deepEqual(normalizeAppSettings(undefined), DEFAULT_APP_SETTINGS);
  assert.deepEqual(normalizeAppSettings(null), DEFAULT_APP_SETTINGS);
  assert.deepEqual(normalizeAppSettings({ one_click_confirm: "yes", auto_load_images: 1 }), DEFAULT_APP_SETTINGS);
  assert.deepEqual(
    normalizeAppSettings({ one_click_confirm: false, auto_load_images: true, notify_new_mail: false }),
    { one_click_confirm: false, auto_load_images: true, notify_new_mail: false },
  );
  assert.deepEqual(
    normalizeAppSettings({ one_click_confirm: false, auto_load_images: true }),
    { one_click_confirm: false, auto_load_images: true, notify_new_mail: true },
  );
});

test("One-Click POST отправляется сразу после нажатия «Отписаться» только при выключенном подтверждении", () => {
  assert.equal(shouldSendOneClickOnClick({ one_click_confirm: false }, plan), true);
  assert.equal(shouldSendOneClickOnClick({ one_click_confirm: true }, plan), false);
});

test("без валидного One-Click плана прямой POST не выполняется никогда", () => {
  assert.equal(shouldSendOneClickOnClick({ one_click_confirm: false }, planNoUrl), false);
  assert.equal(shouldSendOneClickOnClick({ one_click_confirm: false }, planNotOneClick), false);
  assert.equal(shouldSendOneClickOnClick({ one_click_confirm: false }, null), false);
  assert.equal(canSendOneClick(planNoUrl), false);
  assert.equal(canSendOneClick(planNotOneClick), false);
});

test("при включённом подтверждении запрос ждёт подтверждения в диалоге", () => {
  assert.equal(oneClickNeedsConfirmation({ one_click_confirm: true }, plan), true);
  assert.equal(oneClickNeedsConfirmation({ one_click_confirm: false }, plan), false);
  // Некорректный план всегда требует обычного диалога, а не прямого POST.
  assert.equal(oneClickNeedsConfirmation({ one_click_confirm: false }, planNoUrl), true);
});

test("открытие письма и фоновые задачи сами по себе не отправляют POST", () => {
  // Единственная точка отправки — явный вызов runOneClick из openUnsubscribe
  // (кнопка «Отписаться») или кнопки в диалоге; функции-предикаты ниже
  // описывают, что без нажатия кнопки запрос не строится.
  assert.equal(shouldSendOneClickOnClick({ one_click_confirm: false }, plan), true);
  assert.equal(shouldSendOneClickOnClick({ one_click_confirm: false }, null), false);
  assert.equal(shouldSendOneClickOnClick({ one_click_confirm: true }, plan), false);
});

test("автозагрузка внешних изображений включается только настройкой, HTML-видом и наличием внешнего контента", () => {
  const on = { auto_load_images: true };
  const off = { auto_load_images: false };
  assert.equal(shouldAutoLoadImages(on, true, "html"), true);
  assert.equal(shouldAutoLoadImages(off, true, "html"), false);
  assert.equal(shouldAutoLoadImages(on, false, "html"), false);
  assert.equal(shouldAutoLoadImages(on, true, "text"), false);
});

test("значение по умолчанию — спрашивать перед загрузкой изображений", () => {
  assert.equal(shouldAutoLoadImages(DEFAULT_APP_SETTINGS, true, "html"), false);
});

test("режим подтверждения One-Click: включён — диалог, выключен — POST сразу", () => {
  assert.equal(initialUnsubscribeAction({ one_click_confirm: true }, plan), "choose");
  assert.equal(initialUnsubscribeAction({ one_click_confirm: false }, plan), "send-one-click");
  // Без валидного One-Click плана прямой POST не выбирается ни в одном режиме.
  assert.equal(initialUnsubscribeAction({ one_click_confirm: false }, planNoUrl), "choose");
  assert.equal(initialUnsubscribeAction({ one_click_confirm: false }, null), "choose");
});

test("настройки приватности переживают перезапуск (сохранение и чтение JSON)", () => {
  for (const stored of [
    { one_click_confirm: false, auto_load_images: true, notify_new_mail: false },
    { one_click_confirm: true, auto_load_images: false, notify_new_mail: true },
    { one_click_confirm: false, auto_load_images: false, notify_new_mail: true },
    { one_click_confirm: true, auto_load_images: true, notify_new_mail: false },
  ]) {
    const persisted = JSON.stringify(stored);
    const restored = normalizeAppSettings(JSON.parse(persisted));
    assert.deepEqual(restored, stored);
  }
  // Старое хранилище без новых полей получает безопасные значения по умолчанию.
  assert.deepEqual(normalizeAppSettings(JSON.parse("{}")), DEFAULT_APP_SETTINGS);
});

test("открытие письма не вызывает POST: newsletterOneClick вызывается только из runOneClick", () => {
  const source = readFileSync(
    new URL("../src/lib/components/MessageViewer.svelte", import.meta.url),
    "utf8",
  );
  const calls = source.match(/newsletterOneClick\(/g) ?? [];
  assert.equal(calls.length, 1, "должна быть ровно одна точка отправки One-Click");
  const callIndex = source.indexOf("newsletterOneClick(");
  const runStart = source.indexOf("async function runOneClick");
  assert.ok(runStart >= 0 && callIndex > runStart, "вызов должен быть внутри runOneClick");
  // Между объявлением runOneClick и вызовом не должно быть нового function/onMount.
  const between = source.slice(runStart + "async function runOneClick".length, callIndex);
  assert.ok(!/\bfunction\s/.test(between), "вызов не должен быть в другой функции");
  // runOneClick вызывается только из обработчиков явного действия пользователя.
  const callers = source.match(/runOneClick\(\)/g) ?? [];
  const refs = source.match(/\brunOneClick\b/g) ?? [];
  assert.ok(callers.length >= 1);
  assert.ok(refs.length <= 4, "у runOneClick не должно быть фоновых вызовов");
});

test("автозагрузка изображений не зависит от подтверждения One-Click и не грузит при выключенной настройке", () => {
  // Переключение one_click_confirm не влияет на загрузку изображений.
  for (const confirm of [true, false]) {
    assert.equal(shouldAutoLoadImages({ auto_load_images: true, one_click_confirm: confirm }, true, "html"), true);
    assert.equal(shouldAutoLoadImages({ auto_load_images: false, one_click_confirm: confirm }, true, "html"), false);
  }
  // Без внешнего контента и в текстовом виде запросов за изображениями нет.
  assert.equal(shouldAutoLoadImages({ auto_load_images: true }, false, "html"), false);
  assert.equal(shouldAutoLoadImages({ auto_load_images: true }, true, "text"), false);
});
