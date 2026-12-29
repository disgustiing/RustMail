import assert from "node:assert/strict";
import { test } from "node:test";

import {
  applyGoogleLoginCancelError,
  applyGoogleLoginCancelResult,
  applyGoogleLoginEvent,
  applyGoogleLoginStarted,
  applyGoogleLoginStartError,
  beginGoogleLoginStart,
  canStartGoogleLogin,
  initialGoogleLoginState,
  parseGoogleLoginFinished,
  type GoogleLoginState,
} from "../src/lib/googleLogin.ts";
import type { GoogleLoginFinished } from "../src/lib/types.ts";

const FALLBACK = "неизвестная ошибка";

function event(overrides: Partial<GoogleLoginFinished>): GoogleLoginFinished {
  return {
    attemptId: 1,
    status: "connected",
    accountId: "acc-1",
    email: "user@example.com",
    code: null,
    message: null,
    ...overrides,
  };
}

const waiting = (attemptId: number): GoogleLoginState => ({ status: "waiting", attemptId });

test("parseGoogleLoginFinished принимает безопасные события connected/cancelled/error", () => {
  assert.deepEqual(
    parseGoogleLoginFinished({
      attemptId: 7,
      status: "connected",
      accountId: "acc-7",
      email: "user@example.com",
      code: null,
      message: null,
    }),
    {
      attemptId: 7,
      status: "connected",
      accountId: "acc-7",
      email: "user@example.com",
      code: null,
      message: null,
    },
  );
  assert.equal(
    parseGoogleLoginFinished({ attemptId: 1, status: "cancelled" })?.status,
    "cancelled",
  );
  const failed = parseGoogleLoginFinished({
    attemptId: 2,
    status: "error",
    code: "oauth_denied",
    message: "Доступ не предоставлен",
  });
  assert.equal(failed?.code, "oauth_denied");
  assert.equal(failed?.message, "Доступ не предоставлен");
  assert.equal(parseGoogleLoginFinished({ attemptId: 2, status: "error" })?.email, null);
});

test("parseGoogleLoginFinished отклоняет некорректную нагрузку", () => {
  const invalid: unknown[] = [
    null,
    undefined,
    "connected",
    42,
    [],
    { status: "connected" },
    { status: "connected", attemptId: 0 },
    { status: "connected", attemptId: -3 },
    { status: "connected", attemptId: 1.5 },
    { status: "connected", attemptId: "1" },
    { status: "connected", attemptId: Number.NaN },
    { status: "unknown", attemptId: 1 },
    { status: "success", attemptId: 1 },
  ];
  for (const raw of invalid) {
    assert.equal(parseGoogleLoginFinished(raw), null, JSON.stringify(raw));
  }
});

test("parseGoogleLoginFinished не пропускает токены и лишние поля в состояние", () => {
  const raw = {
    attemptId: 3,
    status: "connected",
    accountId: "acc-3",
    email: "user@example.com",
    code: null,
    message: null,
    accessToken: "synthetic-access-token",
    refreshToken: "1//secret-refresh",
    idToken: "eyJ.secret.id",
    access_token: "synthetic-access-token",
    token: "secret",
  };
  const parsed = parseGoogleLoginFinished(raw);
  assert.ok(parsed);
  assert.deepEqual(Object.keys(parsed).sort(), [
    "accountId",
    "attemptId",
    "code",
    "email",
    "message",
    "status",
  ]);
  assert.doesNotMatch(JSON.stringify(parsed), /secret|ya29|eyJ/);

  const next = applyGoogleLoginEvent(waiting(3), parsed, FALLBACK);
  assert.deepEqual(next, { status: "connected", email: "user@example.com" });
  assert.doesNotMatch(JSON.stringify(next), /secret|ya29|eyJ|acc-3/);
});

test("успешное событие текущей попытки переводит состояние в connected", () => {
  const next = applyGoogleLoginEvent(
    waiting(4),
    event({ attemptId: 4, email: "alice@gmail.com" }),
    FALLBACK,
  );
  assert.deepEqual(next, { status: "connected", email: "alice@gmail.com" });
});

test("событие cancelled переводит текущую попытку в cancelled", () => {
  const next = applyGoogleLoginEvent(waiting(4), event({ attemptId: 4, status: "cancelled" }), FALLBACK);
  assert.deepEqual(next, { status: "cancelled" });
});

test("ошибка показывает понятное сообщение, а пустое — заменяется фолбэком", () => {
  const withMessage = applyGoogleLoginEvent(
    waiting(1),
    event({ status: "error", message: "  Доступ отклонён  " }),
    FALLBACK,
  );
  assert.deepEqual(withMessage, { status: "error", message: "Доступ отклонён" });

  const emptyMessage = applyGoogleLoginEvent(
    waiting(1),
    event({ status: "error", message: "   " }),
    FALLBACK,
  );
  assert.deepEqual(emptyMessage, { status: "error", message: FALLBACK });

  const noMessage = applyGoogleLoginEvent(
    waiting(1),
    event({ status: "error", message: null }),
    FALLBACK,
  );
  assert.deepEqual(noMessage, { status: "error", message: FALLBACK });
});

test("запоздалое событие предыдущей попытки не меняет новую попытку (regression)", () => {
  const second = waiting(2);
  const stale = applyGoogleLoginEvent(
    second,
    event({ attemptId: 1, status: "connected", email: "old@example.com" }),
    FALLBACK,
  );
  assert.equal(stale, second);
  assert.deepEqual(stale, { status: "waiting", attemptId: 2 });

  const staleError = applyGoogleLoginEvent(
    second,
    event({ attemptId: 1, status: "error", message: "старая ошибка" }),
    FALLBACK,
  );
  assert.equal(staleError, second);
});

test("событие игнорируется в состояниях idle/starting/connected/cancelled/error", () => {
  const states: GoogleLoginState[] = [
    initialGoogleLoginState(),
    { status: "starting" },
    { status: "connected", email: "user@example.com" },
    { status: "cancelled" },
    { status: "error", message: "прошлая ошибка" },
  ];
  for (const state of states) {
    const next = applyGoogleLoginEvent(state, event({ attemptId: 1 }), FALLBACK);
    assert.equal(next, state, JSON.stringify(state));
  }
});

test("повторный запуск: старый late-event не трогает попытку 2, новый завершает её", () => {
  const connected = applyGoogleLoginEvent(waiting(1), event({ attemptId: 1 }), FALLBACK);
  assert.equal(canStartGoogleLogin(connected, false), true);

  let state = beginGoogleLoginStart();
  assert.deepEqual(state, { status: "starting" });
  assert.equal(canStartGoogleLogin(state, false), false);

  state = applyGoogleLoginStarted(state, { attemptId: 2 }, FALLBACK);
  assert.deepEqual(state, { status: "waiting", attemptId: 2 });

  const afterStale = applyGoogleLoginEvent(state, event({ attemptId: 1, status: "cancelled" }), FALLBACK);
  assert.deepEqual(afterStale, { status: "waiting", attemptId: 2 });

  const afterFresh = applyGoogleLoginEvent(
    afterStale,
    event({ attemptId: 2, status: "connected", email: "new@example.com" }),
    FALLBACK,
  );
  assert.deepEqual(afterFresh, { status: "connected", email: "new@example.com" });
});

test("двойной клик не запускает вторую попытку, пока первая в процессе старта (regression)", () => {
  let state: GoogleLoginState = initialGoogleLoginState();
  assert.equal(canStartGoogleLogin(state, false), true);

  state = beginGoogleLoginStart();
  assert.equal(canStartGoogleLogin(state, false), false);

  state = applyGoogleLoginStarted(state, { attemptId: 1 }, FALLBACK);
  assert.deepEqual(state, { status: "waiting", attemptId: 1 });
  assert.equal(canStartGoogleLogin(state, false), false);
});

test("запуск запрещён во время сохранения Client ID", () => {
  assert.equal(canStartGoogleLogin(initialGoogleLoginState(), true), false);
  assert.equal(canStartGoogleLogin({ status: "error", message: "x" }, false), true);
  assert.equal(canStartGoogleLogin({ status: "cancelled" }, false), true);
});

test("ответ start_google_login с неверным номером не оставляет UI в starting", () => {
  const starting: GoogleLoginState = { status: "starting" };
  for (const attemptId of [0, -1, 1.5, Number.NaN]) {
    assert.deepEqual(
      applyGoogleLoginStarted(starting, { attemptId }, FALLBACK),
      { status: "error", message: FALLBACK },
    );
  }
  const done: GoogleLoginState = { status: "waiting", attemptId: 5 };
  assert.equal(applyGoogleLoginStarted(done, { attemptId: 6 }, FALLBACK), done);
});

test("ошибка запуска показывается только для состояния starting", () => {
  assert.deepEqual(applyGoogleLoginStartError({ status: "starting" }, "нет связи", FALLBACK), {
    status: "error",
    message: "нет связи",
  });
  assert.deepEqual(applyGoogleLoginStartError({ status: "starting" }, "  ", FALLBACK), {
    status: "error",
    message: FALLBACK,
  });
  const waiting2 = waiting(2);
  assert.equal(applyGoogleLoginStartError(waiting2, "поздняя ошибка", FALLBACK), waiting2);
});

test("неподтверждённая отмена возвращает idle только для своей ожидающей попытки", () => {
  assert.deepEqual(applyGoogleLoginCancelResult(waiting(1), 1, false), { status: "idle" });
  const stillWaiting = waiting(1);
  assert.equal(applyGoogleLoginCancelResult(stillWaiting, 1, true), stillWaiting);
  const otherAttempt = waiting(2);
  assert.equal(applyGoogleLoginCancelResult(otherAttempt, 1, false), otherAttempt);
  const connected: GoogleLoginState = { status: "connected", email: "user@example.com" };
  assert.equal(applyGoogleLoginCancelResult(connected, 1, false), connected);
});

test("ошибка IPC отмены не перетирает уже завершённую попытку (regression)", () => {
  const connected: GoogleLoginState = { status: "connected", email: "user@example.com" };
  assert.equal(applyGoogleLoginCancelError(connected, 1, "сбой связи", FALLBACK), connected);
  const cancelled: GoogleLoginState = { status: "cancelled" };
  assert.equal(applyGoogleLoginCancelError(cancelled, 1, "сбой связи", FALLBACK), cancelled);

  assert.deepEqual(applyGoogleLoginCancelError(waiting(1), 1, "сбой связи", FALLBACK), {
    status: "error",
    message: "сбой связи",
  });
  assert.deepEqual(applyGoogleLoginCancelError(waiting(1), 1, null, FALLBACK), {
    status: "error",
    message: FALLBACK,
  });
  const otherAttempt = waiting(2);
  assert.equal(applyGoogleLoginCancelError(otherAttempt, 1, "сбой связи", FALLBACK), otherAttempt);
});

test("отмена завершённой пользователем попытки оставляет connected", () => {
  let state = waiting(3);
  state = applyGoogleLoginEvent(state, event({ attemptId: 3, status: "connected" }), FALLBACK);
  assert.deepEqual(state, { status: "connected", email: "user@example.com" });
  state = applyGoogleLoginCancelResult(state, 3, false);
  assert.deepEqual(state, { status: "connected", email: "user@example.com" });
});
