import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { initialUnsubscribeAction } from "../src/lib/privacySettings.ts";
import {
  beginOneClick,
  beginUnsubscribeOperation,
  closeUnsubscribeMenu,
  finishUnsubscribeOperation,
  initialUnsubscribeState,
  openUnsubscribeMenu,
  resetUnsubscribeState,
} from "../src/lib/unsubscribeState.ts";

const errorOutcome = { kind: "error" as const, text: "Ошибка отписки" };
const okOutcome = { kind: "ok" as const, text: "Готово" };
const plan = { one_click: true, https_url: "https://example.com/unsub" };

function failedAttempt() {
  let state = openUnsubscribeMenu(initialUnsubscribeState());
  const started = beginOneClick(state);
  assert.ok(started);
  state = finishUnsubscribeOperation(started.state, started.seq, errorOutcome);
  return state;
}

test("после ошибки закрытие меню очищает результат, загрузку и признак попытки", () => {
  const failed = failedAttempt();
  assert.deepEqual(failed.outcome, errorOutcome);
  const closed = closeUnsubscribeMenu(failed);
  assert.ok(closed);
  assert.equal(closed.open, false);
  assert.equal(closed.busy, false);
  assert.equal(closed.attempted, false);
  assert.equal(closed.outcome, null);
});

test("повторное открытие меню не показывает старую ошибку или успех", () => {
  for (const outcome of [errorOutcome, okOutcome]) {
    const state = openUnsubscribeMenu(initialUnsubscribeState());
    const started = beginOneClick(state);
    assert.ok(started);
    const finished = finishUnsubscribeOperation(started.state, started.seq, outcome);
    assert.deepEqual(finished.outcome, outcome);

    const closed = closeUnsubscribeMenu(finished);
    assert.ok(closed);
    const reopened = openUnsubscribeMenu(closed);
    assert.equal(reopened.open, true);
    assert.equal(reopened.outcome, null);
    assert.equal(reopened.busy, false);
    assert.equal(reopened.attempted, false);
  }
});

test("смена письма полностью сбрасывает состояние отписки", () => {
  const failed = failedAttempt();
  const reset = resetUnsubscribeState(failed);
  assert.equal(reset.open, false);
  assert.equal(reset.busy, false);
  assert.equal(reset.attempted, false);
  assert.equal(reset.outcome, null);
  assert.ok(reset.seq > failed.seq);
});

test("ответ запроса от предыдущего письма или закрытого меню игнорируется", () => {
  const state = openUnsubscribeMenu(initialUnsubscribeState());
  const started = beginOneClick(state);
  assert.ok(started);

  const afterMessageChange = resetUnsubscribeState(started.state);
  const stale = finishUnsubscribeOperation(afterMessageChange, started.seq, errorOutcome);
  assert.equal(stale, afterMessageChange);
  assert.equal(stale.outcome, null);

  const openedForNext = openUnsubscribeMenu(resetUnsubscribeState(failedAttempt()));
  const staleOpen = finishUnsubscribeOperation(openedForNext, started.seq, okOutcome);
  assert.equal(staleOpen, openedForNext);
  assert.equal(staleOpen.outcome, null);
});

test("во время запроса показывается загрузка, а повторный POST запрещён", () => {
  const state = openUnsubscribeMenu(initialUnsubscribeState());
  const started = beginOneClick(state);
  assert.ok(started);
  assert.equal(started.state.busy, true);
  assert.equal(started.state.outcome, null);
  assert.equal(beginOneClick(started.state), null, "повторный POST во время запроса запрещён");
  assert.equal(beginUnsubscribeOperation(started.state), null);
  assert.equal(closeUnsubscribeMenu(started.state), null, "меню не закрывается во время запроса");
});

test("после завершения показывается только актуальный результат", () => {
  const state = openUnsubscribeMenu(initialUnsubscribeState());
  const started = beginOneClick(state);
  assert.ok(started);
  const finished = finishUnsubscribeOperation(started.state, started.seq, okOutcome);
  assert.equal(finished.busy, false);
  assert.deepEqual(finished.outcome, okOutcome);
  assert.equal(beginOneClick(finished), null, "повтор в том же открытом меню запрещён");
});

test("смена настройки подтверждения действует при следующем нажатии «Отписаться»", () => {
  // Ошибка при включённом подтверждении, затем закрытие меню.
  const failed = failedAttempt();
  const closed = closeUnsubscribeMenu(failed);
  assert.ok(closed);

  // Пользователь выключил подтверждение и снова нажал «Отписаться».
  const settings = { one_click_confirm: false };
  assert.equal(initialUnsubscribeAction(settings, plan), "send-one-click");
  const reopened = openUnsubscribeMenu(closed);
  assert.equal(reopened.outcome, null, "старая ошибка не должна отображаться");
  const started = beginOneClick(reopened);
  assert.ok(started, "новый POST после явного нажатия должен запускаться");
  assert.equal(started.state.busy, true);

  // При включённом подтверждении нового POST нет до нажатия в диалоге.
  const confirmOn = openUnsubscribeMenu(closeUnsubscribeMenu(failedAttempt()) ?? failed);
  assert.equal(initialUnsubscribeAction({ one_click_confirm: true }, plan), "choose");
  assert.equal(confirmOn.busy, false);
  assert.equal(confirmOn.attempted, false);
  assert.ok(beginOneClick(confirmOn), "POST отправляется только по явной кнопке в диалоге");
});

test("сброс отписки при открытии письма не создаёт реактивную петлю эффекта", () => {
  const source = readFileSync(
    new URL("../src/lib/components/MessageViewer.svelte", import.meta.url),
    "utf8",
  );
  assert.ok(/import\s*\{[^}]*\buntrack\b[^}]*\}\s*from\s*"svelte"/.test(source));
  const start = source.indexOf("$effect(() => {\n    const id = messageId;");
  assert.ok(start >= 0, "эффект загрузки письма должен существовать");
  const end = source.indexOf("getMessageBody(", start);
  assert.ok(end > start);
  const body = source.slice(start, end);
  assert.ok(
    body.includes("resetUnsubscribeState(untrack(() => unsub))"),
    "сброс unsub должен читать состояние вне отслеживания",
  );
  assert.ok(
    !/resetUnsubscribeState\(\s*unsub\s*\)/.test(body),
    "чтение unsub внутри эффекта делает его зависимостью от самого себя",
  );
});

test("повторное открытие меню само по себе не запускает POST", () => {
  let state = openUnsubscribeMenu(initialUnsubscribeState());
  const started = beginOneClick(state);
  assert.ok(started);
  state = finishUnsubscribeOperation(started.state, started.seq, errorOutcome);
  state = closeUnsubscribeMenu(state) ?? state;
  const reopened = openUnsubscribeMenu(state);
  // Открытие только готовит состояние; busy остаётся false, POST не начат.
  assert.equal(reopened.busy, false);
  assert.equal(reopened.attempted, false);
  assert.equal(reopened.outcome, null);
});
