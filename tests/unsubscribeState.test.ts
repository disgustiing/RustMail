import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { compileModule, parse } from "svelte/compiler";
import { tick, untrack } from "svelte/internal/client";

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

test("сброс отписки при открытии письма не создаёт реактивную петлю эффекта", async () => {
  const source = readFileSync(
    new URL("../src/lib/components/MessageViewer.svelte", import.meta.url),
    "utf8",
  ).replace(/\r?\n/g, "\r\n");
  const ast = parse(source);
  assert.ok(
    ast.instance?.content.body.some(
      (statement) =>
        statement.type === "ImportDeclaration" &&
        statement.source.value === "svelte" &&
        statement.specifiers.some(
          (specifier) =>
            specifier.type === "ImportSpecifier" && specifier.imported.name === "untrack",
        ),
    ),
    "компонент должен импортировать untrack из Svelte",
  );
  const effect = ast.instance?.content.body.find(
    (statement) =>
      statement.type === "ExpressionStatement" &&
      statement.expression.type === "CallExpression" &&
      statement.expression.callee.type === "Identifier" &&
      statement.expression.callee.name === "$effect" &&
      statement.expression.arguments[0]?.type === "ArrowFunctionExpression" &&
      statement.expression.arguments[0].body.type === "BlockStatement" &&
      statement.expression.arguments[0].body.body.some(
        (entry) =>
          entry.type === "ExpressionStatement" &&
          entry.expression.type === "CallExpression" &&
          entry.expression.callee.type === "MemberExpression" &&
          entry.expression.callee.object.type === "CallExpression" &&
          entry.expression.callee.object.callee.type === "Identifier" &&
          entry.expression.callee.object.callee.name === "getMessageBody",
      ),
  );
  assert.ok(effect, "эффект загрузки письма должен существовать");
  const statements = effect.expression.arguments[0].body.body;
  const readsMessageId = statements.some(
    (entry) =>
      entry.type === "VariableDeclaration" &&
      entry.declarations.some(
        (declaration) =>
          declaration.id.type === "Identifier" &&
          declaration.id.name === "id" &&
          declaration.init?.type === "Identifier" &&
          declaration.init.name === "messageId",
      ),
  );
  assert.ok(readsMessageId, "эффект должен зависеть от открытого письма");
  const reset = statements.find(
    (entry) =>
      entry.type === "ExpressionStatement" &&
      entry.expression.type === "AssignmentExpression" &&
      entry.expression.left.type === "Identifier" &&
      entry.expression.left.name === "unsub" &&
      entry.expression.right.type === "CallExpression" &&
      entry.expression.right.callee.type === "Identifier" &&
      entry.expression.right.callee.name === "resetUnsubscribeState",
  );
  assert.ok(reset, "открытие письма должно сбрасывать состояние отписки");
  const fetch = statements.find(
    (entry) =>
      entry.type === "ExpressionStatement" &&
      entry.expression.type === "CallExpression" &&
      entry.expression.callee.type === "MemberExpression" &&
      entry.expression.callee.object.type === "CallExpression" &&
      entry.expression.callee.object.callee.type === "Identifier" &&
      entry.expression.callee.object.callee.name === "getMessageBody",
  );
  assert.ok(fetch && reset.end < fetch.start, "сброс должен предшествовать загрузке письма");
  assert.ok(
    statements.slice(0, statements.indexOf(reset)).every(
      (entry) => entry.type === "VariableDeclaration" || entry.type === "ExpressionStatement",
    ),
    "сброс не должен зависеть от ветвления до загрузки письма",
  );

  // Статическая проверка всего эффекта: отслеживаемые чтения unsub вызывают
  // повторный запуск эффекта при записи в unsub. Пропускаем только callback untrack.
  const trackedReads: number[] = [];
  const returns: number[] = [];
  function visit(node: any, parent?: any, key?: string): void {
    if (!node || typeof node !== "object") return;
    if (Array.isArray(node)) {
      for (const child of node) visit(child, parent, key);
      return;
    }
    if (node.type === "ReturnStatement") returns.push(node.start);
    if (node.type === "Identifier" && node.name === "unsub") {
      const assignmentTarget =
        parent?.type === "AssignmentExpression" && key === "left" && parent.operator === "=";
      const propertyName = parent?.type === "Property" && key === "key" && !parent.computed;
      if (!assignmentTarget && !propertyName) trackedReads.push(node.start);
    }
    if (
      node.type === "CallExpression" &&
      node.callee.type === "Identifier" &&
      node.callee.name === "untrack" &&
      node.arguments[0]?.type === "ArrowFunctionExpression"
    ) {
      for (const argument of node.arguments.slice(1)) visit(argument, node, "arguments");
      return;
    }
    for (const [field, child] of Object.entries(node)) visit(child, node, field);
  }
  visit(effect.expression.arguments[0].body);
  assert.deepEqual(trackedReads, [], "эффект не должен отслеживать чтения unsub");
  assert.ok(
    returns.every((position) => reset.end < position),
    "сброс должен предшествовать любому раннему выходу из эффекта",
  );

  // Проверка поведения выполняет только выражение сброса, не весь эффект MessageViewer.
  const resetStatement = source.slice(reset.start, reset.end);
  const harness = compileModule(
    `export function run(initialUnsubscribeState, resetUnsubscribeState, untrack) {
      let messageId = $state(1);
      let unsub = $state(initialUnsubscribeState());
      let runs = 0;
      const dispose = $effect.root(() => {
        $effect(() => {
          const id = messageId;
          runs++;
          ${resetStatement}
        });
      });
      return {
        snapshot: () => ({ runs, unsub }),
        setUnsub: (value) => { unsub = value; },
        open: (id) => { messageId = id; },
        dispose,
      };
    }`,
    { filename: "unsubscribe-effect-test.js", generate: "client" },
  ).js.code.replace(
    "from 'svelte/internal/client'",
    `from '${import.meta.resolve("svelte/internal/client")}'`,
  );
  const { run } = await import(`data:text/javascript,${encodeURIComponent(harness)}`);
  const instance = run(initialUnsubscribeState, resetUnsubscribeState, untrack);
  try {
    await tick();
    assert.equal(instance.snapshot().runs, 1);
    instance.setUnsub(failedAttempt());
    await tick();
    assert.equal(instance.snapshot().runs, 1, "изменение unsub не перезапускает эффект");
    instance.open(2);
    await tick();
    assert.equal(instance.snapshot().runs, 2, "другое письмо запускает сброс один раз");
    assert.equal(instance.snapshot().unsub.outcome, null);
    assert.equal(instance.snapshot().unsub.open, false);
    instance.setUnsub(failedAttempt());
    await tick();
    assert.equal(instance.snapshot().runs, 2, "новое состояние unsub не перезапускает эффект");
    instance.open(1);
    await tick();
    assert.equal(instance.snapshot().runs, 3, "повторное открытие письма запускает сброс один раз");
    assert.equal(instance.snapshot().unsub.outcome, null);
    assert.equal(instance.snapshot().unsub.open, false);
  } finally {
    instance.dispose();
  }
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
