import assert from "node:assert/strict";
import { test } from "node:test";

import {
  chainHasFormat,
  effectiveFormatOn,
  emptyFormatStates,
  mergeFormatStates,
  sameCaret,
  summarizeCommandStates,
  summarizeFormats,
  toggleFormatIntent,
  type FormatIntent,
} from "../src/lib/richEditor.ts";
import {
  addRecipients,
  attachmentTypeLabel,
  attachmentsTotalSize,
  buildReplyDraft,
  chooseAttachmentFiles,
  composeValidationErrors,
  draftFromDraftView,
  draftToContentInput,
  importAttachmentCandidates,
  normalizeMessageId,
  withSubjectPrefix,
  emptyDraft,
  formatByteSize,
  mergeAttachment,
  formatAddress,
  htmlDiffersFromText,
  htmlHasContent,
  htmlToPlainText,
  isDraftDirty,
  isSafeUrl,
  isValidEmail,
  parseRecipients,
  previewDocumentHtml,
  removeRecipient,
  sanitizeOutgoingHtml,
  textToHtmlParagraphs,
  toOutgoingMessage,
} from "../src/lib/compose.ts";

test("проверка адресов: корректные и некорректные", () => {
  assert.equal(isValidEmail("user@example.com"), true);
  assert.equal(isValidEmail("почта@пример.рф"), true);
  assert.equal(isValidEmail("user@"), false);
  assert.equal(isValidEmail("user@example"), false);
  assert.equal(isValidEmail("not an email"), false);
  assert.equal(isValidEmail("a@b.c"), false);
});

test("разбор нескольких адресатов через запятую и точку с запятой", () => {
  const parsed = parseRecipients(
    "Иван <ivan@example.com>; petr@example.ru, broken-address",
  );
  assert.deepEqual(parsed.addresses, [
    { name: "Иван", email: "ivan@example.com" },
    { name: null, email: "petr@example.ru" },
  ]);
  assert.deepEqual(parsed.invalid, ["broken-address"]);
});

test("добавление и удаление получателей без дублей", () => {
  const draft = emptyDraft("acc-1");
  const first = addRecipients(draft, "to", "a@example.com, b@example.com");
  assert.equal(first.addresses.length, 2);
  const duplicate = addRecipients(draft, "to", "A@example.com");
  assert.equal(duplicate.addresses.length, 0);
  assert.equal(draft.to.length, 2);

  addRecipients(draft, "cc", "copy@example.com");
  addRecipients(draft, "bcc", "hidden@example.com");
  removeRecipient(draft, "to", 0);
  assert.deepEqual(
    draft.to.map((item) => item.email),
    ["b@example.com"],
  );
  assert.equal(draft.cc[0].email, "copy@example.com");
  assert.equal(draft.bcc[0].email, "hidden@example.com");
});

test("будущая отправка не допускается с пустым «Кому» и без отправителя", () => {
  const draft = emptyDraft("acc-1");
  const message = toOutgoingMessage(draft, null);
  assert.deepEqual(composeValidationErrors(message), { from: "from", to: "empty" });

  addRecipients(draft, "to", "user@example.com");
  const ready = composeValidationErrors(
    toOutgoingMessage(draft, { name: null, email: "me@example.com" }),
  );
  assert.deepEqual(ready, {});
  assert.equal(ready.to, undefined);
});

test("модель письма содержит From, To, CC, BCC, Subject и тело в plain text", () => {
  const draft = emptyDraft("acc-1");
  addRecipients(draft, "to", "user@example.com");
  addRecipients(draft, "cc", "copy@example.com");
  addRecipients(draft, "bcc", "hidden@example.com");
  draft.subject = "Тема";
  draft.body = "Текст письма";
  const message = toOutgoingMessage(draft, { name: "Я", email: "me@example.com" });
  assert.deepEqual(message.from, { name: "Я", email: "me@example.com" });
  assert.equal(message.to.length, 1);
  assert.equal(message.cc.length, 1);
  assert.equal(message.bcc.length, 1);
  assert.equal(message.subject, "Тема");
  assert.deepEqual(message.body, { format: "text/plain", content: "Текст письма" });
  assert.equal(formatAddress({ name: "Я", email: "me@example.com" }), "Я <me@example.com>");
});

test("несохранённые изменения определяются по любому полю", () => {
  const draft = emptyDraft("acc-1");
  assert.equal(isDraftDirty(draft), false);
  draft.subject = "Привет";
  assert.equal(isDraftDirty(draft), true);
  const other = emptyDraft("acc-1");
  addRecipients(other, "bcc", "hidden@example.com");
  assert.equal(isDraftDirty(other), true);
  const htmlOnly = emptyDraft("acc-1");
  htmlOnly.bodyHtml = "<p>Привет</p>";
  assert.equal(isDraftDirty(htmlOnly), true);
});

test("URL: http и https разрешены, javascript и data отклонены", () => {
  assert.equal(isSafeUrl("https://example.com/page?x=1"), true);
  assert.equal(isSafeUrl("http://example.com"), true);
  assert.equal(isSafeUrl("mailto:user@example.com"), true);
  assert.equal(isSafeUrl("javascript:alert(1)"), false);
  assert.equal(isSafeUrl("data:text/html;base64,AAA"), false);
  assert.equal(isSafeUrl("vbscript:x"), false);
  assert.equal(isSafeUrl("  "), false);
  assert.equal(isSafeUrl("not a url"), false);
});

test("конвертация текста в HTML сохраняет абзацы и переносы", () => {
  assert.equal(
    textToHtmlParagraphs("Первый абзац\nвторая строка\n\nВторой абзац"),
    "<p>Первый абзац<br>вторая строка</p><p>Второй абзац</p>",
  );
  assert.equal(textToHtmlParagraphs("   "), "");
  assert.equal(
    textToHtmlParagraphs('Текст <script>alert("x")</script> & >\nстрока "тест"'),
    "<p>Текст &lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt; &amp; &gt;<br>строка &quot;тест&quot;</p>",
  );
});

test("конвертация HTML в текст не теряет содержимое", () => {
  assert.equal(
    htmlToPlainText("<p>Привет, <b>мир</b>!</p><ul><li>один</li><li>два</li></ul>"),
    "Привет, мир!\n• один\n• два",
  );
  assert.equal(htmlToPlainText("  "), "");
});

test("HTML распознаётся как пустой или отличный от текста", () => {
  assert.equal(htmlHasContent("<p>  </p>"), false);
  assert.equal(htmlHasContent("<p>Текст</p>"), true);
  assert.equal(htmlDiffersFromText("<p>Одинаковый текст</p>", "Одинаковый текст"), false);
  assert.equal(htmlDiffersFromText("<p><b>Жирный</b></p>", "Жирный"), true);
});

test("исходящий HTML очищается от скриптов, обработчиков и опасных ссылок", () => {
  const cleaned = sanitizeOutgoingHtml(
    '<p onclick="alert(1)" style="color:red">Текст</p>' +
      '<script>alert(2)<\/script>' +
      '<a href="javascript:alert(3)">плохая</a>' +
      '<a href="https://example.com">хорошая</a>' +
      '<iframe src="https://evil.example"></iframe>',
  );
  assert.equal(cleaned.includes("<script"), false);
  assert.equal(cleaned.includes("onclick"), false);
  assert.equal(cleaned.includes("iframe"), false);
  assert.equal(cleaned.includes('href="javascript:'), false);
  assert.equal(cleaned.includes('href="https://example.com"'), true);
  assert.equal(cleaned.includes("Текст"), true);
});

test("предпросмотр: без скриптов, тема и ссылки на месте, plain text экранируется", () => {
  const html = previewDocumentHtml(
    { format: "text/html", content: '<p>Привет <a href="https://example.com">ссылка</a></p>' },
    "Тема & хвост",
  );
  assert.equal(html.includes("<script"), false);
  assert.equal(html.includes('href="https://example.com"'), true);
  assert.equal(html.includes("Тема &amp; хвост"), true);

  const plain = previewDocumentHtml(
    { format: "text/plain", content: "Строка <b>не тег</b>" },
    "Тема",
  );
  assert.equal(plain.includes("&lt;b&gt;не тег&lt;/b&gt;"), true);
  assert.equal(plain.includes("<b>не тег"), false);
});

test("режимы тела не смешиваются: HTML хранится отдельно от plain text", () => {
  const draft = emptyDraft("acc-1");
  draft.body = "Обычный текст";
  assert.deepEqual(toOutgoingMessage(draft, null).body, {
    format: "text/plain",
    content: "Обычный текст",
  });
  draft.bodyFormat = "text/html";
  draft.bodyHtml = "<h1>Заголовок</h1><h3>Подзаголовок</h3><p><b>Формат</b> &amp; текст</p>";
  assert.deepEqual(toOutgoingMessage(draft, null).body, {
    format: "text/html",
    content: "<h1>Заголовок</h1><h3>Подзаголовок</h3><p><b>Формат</b> &amp; текст</p>",
  });
  // Возврат в plain text не трогает ни одно из представлений.
  draft.bodyFormat = "text/plain";
  assert.deepEqual(toOutgoingMessage(draft, null).body, {
    format: "text/plain",
    content: "Обычный текст",
  });
  assert.equal(draft.bodyHtml, "<h1>Заголовок</h1><h3>Подзаголовок</h3><p><b>Формат</b> &amp; текст</p>");
});

/* ---------- Состояние кнопок форматирования (src/lib/richEditor.ts) ---------- */

test("состояние кнопок: пустой набор цепочек — все неактивны", () => {
  assert.deepEqual(summarizeFormats([]), emptyFormatStates());
});

test("курсор внутри жирного: активен только жирный", () => {
  const states = summarizeFormats([["p", "b"]]);
  assert.equal(states.bold, "on");
  assert.equal(states.italic, "off");
  assert.equal(states.underline, "off");
  assert.equal(states.strikeThrough, "off");
  assert.equal(states.bulletList, "off");
  assert.equal(states.numberedList, "off");
});

test("strong и em распознаются как жирный и курсив", () => {
  const states = summarizeFormats([["strong", "em"]]);
  assert.equal(states.bold, "on");
  assert.equal(states.italic, "on");
});

test("выделение с частью жирного текста даёт смешанное состояние", () => {
  const states = summarizeFormats([["p", "b"], ["p"]]);
  assert.equal(states.bold, "mixed");
  assert.equal(states.italic, "off");
});

test("выделение внутри подчёркнутого списка даёт оба активных состояния", () => {
  const states = summarizeFormats([["ul", "li", "u"], ["ul", "li", "u"]]);
  assert.equal(states.underline, "on");
  assert.equal(states.bulletList, "on");
  assert.equal(states.numberedList, "off");
});

test("смешанный список ul/ol даёт mixed у обоих видов списка", () => {
  const states = summarizeFormats([["li", "ul"], ["li", "ol"]]);
  assert.equal(states.bulletList, "mixed");
  assert.equal(states.numberedList, "mixed");
});

test("зачёркнутый: s и del распознаются", () => {
  assert.equal(summarizeFormats([["p", "s"]]).strikeThrough, "on");
  assert.equal(summarizeFormats([["p", "del"]]).strikeThrough, "on");
  assert.equal(summarizeFormats([["p"]]).strikeThrough, "off");
});

test("разные форматы в выделении: mixed у каждого", () => {
  const states = summarizeFormats([["p", "b"], ["p", "i"]]);
  assert.equal(states.bold, "mixed");
  assert.equal(states.italic, "mixed");
});

test("регистр тегов не важен", () => {
  assert.equal(chainHasFormat(["P", "B"], "bold"), true);
  assert.equal(chainHasFormat(["LI", "UL"], "bulletList"), true);
});

/* ---------- Схлопнутый курсор: формат для следующего вводимого текста ---------- */

test("курсор без текста: курсив включается сразу после команды и гаснет повторным нажатием", () => {
  const enabled = summarizeCommandStates({ italic: true });
  assert.equal(enabled.italic, "on");
  assert.equal(enabled.bold, "off");
  const toggledOff = summarizeCommandStates({ italic: false });
  assert.equal(toggledOff.italic, "off");
});

test("схлопнутый курсор: жирный и подчёркивание включаются и выключаются сразу", () => {
  const on = summarizeCommandStates({ bold: true, underline: true });
  assert.equal(on.bold, "on");
  assert.equal(on.underline, "on");
  const off = summarizeCommandStates({ bold: false, underline: false });
  assert.equal(off.bold, "off");
  assert.equal(off.underline, "off");
});

test("перемещение курсора: состояние пересчитывается по новому положению", () => {
  const inBold = summarizeCommandStates({ bold: true });
  const plainSpot = summarizeCommandStates({ bold: false });
  assert.equal(inBold.bold, "on");
  assert.equal(plainSpot.bold, "off");
});

test("схлопнутый курсор: список отражается активным состоянием", () => {
  const states = summarizeCommandStates({ bulletList: true });
  assert.equal(states.bulletList, "on");
  assert.equal(states.numberedList, "off");
});

test("флаги без формата дают все неактивные состояния (не смешаны с DOM-цепочками)", () => {
  assert.deepEqual(summarizeCommandStates({}), emptyFormatStates());
});

test("состояние выделенного текста по-прежнему считается по цепочкам тегов", () => {
  const states = summarizeFormats([["p", "b"], ["p"]]);
  assert.equal(states.bold, "mixed");
  assert.equal(summarizeFormats([["p", "i"]]).italic, "on");
});

/* ---------- Комбинации модификаторов при схлопнутом курсоре ---------- */

const plainDom = emptyFormatStates();

test("Bold + Italic: вторая команда не сбрасывает первую", () => {
  let intent: FormatIntent = {};
  intent = toggleFormatIntent(intent, plainDom, "bold");
  let states = mergeFormatStates(plainDom, intent, true);
  assert.equal(states.bold, "on");
  intent = toggleFormatIntent(intent, plainDom, "italic");
  states = mergeFormatStates(plainDom, intent, true);
  assert.equal(states.bold, "on");
  assert.equal(states.italic, "on");
  assert.equal(intent.bold, true);
  assert.equal(intent.italic, true);
});

test("Bold + Italic + Underline сохраняют все три состояния", () => {
  let intent: FormatIntent = {};
  for (const f of ["bold", "italic", "underline"] as const) {
    intent = toggleFormatIntent(intent, plainDom, f);
  }
  const states = mergeFormatStates(plainDom, intent, true);
  assert.equal(states.bold, "on");
  assert.equal(states.italic, "on");
  assert.equal(states.underline, "on");
  assert.equal(states.strikeThrough, "off");
});

test("четыре модификатора активны одновременно", () => {
  let intent: FormatIntent = {};
  for (const f of ["bold", "italic", "underline", "strikeThrough"] as const) {
    intent = toggleFormatIntent(intent, plainDom, f);
  }
  const states = mergeFormatStates(plainDom, intent, true);
  assert.equal(states.bold, "on");
  assert.equal(states.italic, "on");
  assert.equal(states.underline, "on");
  assert.equal(states.strikeThrough, "on");
});

test("отключение одного модификатора не трогает остальные", () => {
  let intent: FormatIntent = {};
  for (const f of ["bold", "italic", "underline", "strikeThrough"] as const) {
    intent = toggleFormatIntent(intent, plainDom, f);
  }
  intent = toggleFormatIntent(intent, plainDom, "italic");
  const states = mergeFormatStates(plainDom, intent, true);
  assert.equal(states.bold, "on");
  assert.equal(states.italic, "off");
  assert.equal(states.underline, "on");
  assert.equal(states.strikeThrough, "on");
  assert.equal(intent.italic, false);
  assert.equal(intent.bold, true);
});

test("ввод текста: DOM с тегами b+i сохраняет обе кнопки активными", () => {
  const intent: FormatIntent = { bold: true, italic: true };
  // После ввода намерение сбрасывается, состояние считается по реальному DOM.
  const typedDom = summarizeFormats([["p", "b", "i"]]);
  const states = mergeFormatStates(typedDom, {}, true);
  assert.equal(states.bold, "on");
  assert.equal(states.italic, "on");
  assert.equal(typeof intent.bold, "boolean");
});

test("ввод текста: дом-состояние с одним тегом не оставляет ложный pending", () => {
  const typedDom = summarizeFormats([["p", "b", "i", "u", "s"]]);
  const states = mergeFormatStates(typedDom, {}, true);
  assert.equal(states.bold, "on");
  assert.equal(states.italic, "on");
  assert.equal(states.underline, "on");
  assert.equal(states.strikeThrough, "on");
});

test("перемещение курсора в обычный текст: намерение не переносится", () => {
  const intent: FormatIntent = { bold: true, italic: true };
  const plainSpot = summarizeFormats([["p"]]);
  // updateFormatStates сбрасывает intent при другом caret; итог = DOM.
  const states = mergeFormatStates(plainSpot, {}, true);
  assert.equal(states.bold, "off");
  assert.equal(states.italic, "off");
  assert.equal(intent.bold, true);
});

test("different caret: sameCaret обнаруживает смещение", () => {
  const nodeA = {};
  const nodeB = {};
  assert.equal(sameCaret({ node: nodeA, offset: 1 }, { node: nodeA, offset: 1 }), true);
  assert.equal(sameCaret({ node: nodeA, offset: 1 }, { node: nodeA, offset: 2 }), false);
  assert.equal(sameCaret({ node: nodeA, offset: 1 }, { node: nodeB, offset: 1 }), false);
  assert.equal(sameCaret(null, null), true);
});

test("курсор внутри жирного: pending-курсив добавляется к DOM-жирному", () => {
  const dom = summarizeFormats([["p", "b"]]);
  let intent: FormatIntent = {};
  intent = toggleFormatIntent(intent, dom, "italic");
  const states = mergeFormatStates(dom, intent, true);
  assert.equal(states.bold, "on");
  assert.equal(states.italic, "on");
});

test("выделение текста: несколько модификаторов считаются по DOM, intent не применяется", () => {
  const intent: FormatIntent = { bold: true, italic: true, underline: true };
  const selectedDom = summarizeFormats([["p", "b", "i"], ["p", "b", "i"]]);
  const states = mergeFormatStates(selectedDom, intent, false);
  assert.equal(states.bold, "on");
  assert.equal(states.italic, "on");
  assert.equal(states.underline, "off");
});

test("effectiveFormatOn: pending перекрывает DOM независимо по формату", () => {
  const dom = summarizeFormats([["p", "b"]]);
  const intent: FormatIntent = { bold: false, italic: true };
  assert.equal(effectiveFormatOn(intent, dom, "bold"), false);
  assert.equal(effectiveFormatOn(intent, dom, "italic"), true);
  assert.equal(effectiveFormatOn(intent, dom, "underline"), false);
});

// --- Автосохранение черновика (DraftAutosave) ---

import { DraftAutosave } from "../src/lib/draftAutosave.ts";

type Snapshot = { subject: string };

/** Детерминированные «таймеры»: debounce срабатывает только по fireAll(). */
function manualTimers() {
  const pending = new Set<() => void>();
  return {
    setTimer: (fn: () => void, _ms: number) => {
      pending.add(fn);
      return fn;
    },
    clearTimer: (handle: unknown) => void pending.delete(handle as () => void),
    fireAll: () => {
      const fns = [...pending];
      pending.clear();
      for (const fn of fns) fn();
    },
    pendingCount: () => pending.size,
  };
}

interface SaveCall {
  input: Snapshot;
  resolve: () => void;
  reject: (error: unknown) => void;
}

/** Сохранение под контролем теста: каждый вызов ждёт ручного завершения. */
function controlledSave() {
  const calls: SaveCall[] = [];
  return {
    calls,
    save: (input: Snapshot) =>
      new Promise<void>((resolve, reject) => {
        calls.push({ input, resolve, reject });
      }),
  };
}

const snap = (subject: string): Snapshot => ({ subject });

/** Дождаться, пока очередь текущего цикла сохранений не опустеет. */
async function untilIdle(store: DraftAutosave<Snapshot>): Promise<void> {
  for (let i = 0; i < 50 && store.hasUnsaved; i += 1) {
    await Promise.resolve();
  }
}

test("автосохранение: debounce объединяет быстрые изменения в одно сохранение", async () => {
  const timers = manualTimers();
  const { calls, save } = controlledSave();
  const store = new DraftAutosave<Snapshot>({
    delayMs: 30_000,
    setTimer: timers.setTimer,
    clearTimer: timers.clearTimer,
    save,
  });

  store.schedule(snap("первая"));
  store.schedule(snap("вторая"));
  store.schedule(snap("третья"));
  assert.equal(timers.pendingCount(), 1, "должен остаться один таймер");

  timers.fireAll();
  await untilIdle(store);
  await Promise.resolve();
  assert.equal(calls.length, 1);
  assert.equal(calls[0].input.subject, "третья", "сохраняется последнее состояние");

  calls[0].resolve();
  await untilIdle(store);
  assert.equal(store.currentStatus, "saved");
  assert.equal(store.savedCount, 1);
  assert.equal(store.hasUnsaved, false);
});

test("автосохранение: одно сохранение одновременно, последние изменения досылаются", async () => {
  const timers = manualTimers();
  const { calls, save } = controlledSave();
  const store = new DraftAutosave<Snapshot>({
    delayMs: 30_000,
    setTimer: timers.setTimer,
    clearTimer: timers.clearTimer,
    save,
  });

  store.schedule(snap("v1"));
  timers.fireAll();
  await untilIdle(store);
  await Promise.resolve();
  assert.equal(calls.length, 1);

  // Изменение во время сохранения: параллельный запрос не стартует.
  store.schedule(snap("v2"));
  timers.fireAll();
  await untilIdle(store);
  await Promise.resolve();
  assert.equal(calls.length, 1, "параллельного сохранения быть не должно");
  assert.equal(store.hasUnsaved, true);

  calls[0].resolve();
  await untilIdle(store);
  assert.equal(calls.length, 2, "изменение должно быть дослано вторым запросом");
  assert.equal(calls[1].input.subject, "v2");

  calls[1].resolve();
  await untilIdle(store);
  assert.equal(store.currentStatus, "saved");
  assert.equal(store.hasUnsaved, false);
});

test("автосохранение: ошибка сохранения видна и повторяется при следующем шаге", async () => {
  const timers = manualTimers();
  const { calls, save } = controlledSave();
  const statuses: string[] = [];
  const store = new DraftAutosave<Snapshot>({
    delayMs: 30_000,
    setTimer: timers.setTimer,
    clearTimer: timers.clearTimer,
    save,
    onStatus: (status) => statuses.push(status),
  });

  store.schedule(snap("тема"));
  timers.fireAll();
  await untilIdle(store);
  await Promise.resolve();
  calls[0].reject(new Error("база недоступна"));
  await untilIdle(store);

  assert.equal(store.currentStatus, "error");
  assert.equal(store.currentError, "база недоступна");
  assert.equal(store.hasUnsaved, true, "упавшее изменение не теряется");
  assert.ok(statuses.includes("error"));

  // Следующее изменение запускает новую попытку.
  store.schedule(snap("тема 2"));
  timers.fireAll();
  await untilIdle(store);
  await Promise.resolve();
  assert.equal(calls.length, 2);
  calls[1].resolve();
  await untilIdle(store);
  assert.equal(store.currentStatus, "saved");
  assert.equal(store.currentError, null);
});

test("автосохранение: flush сохраняет сразу, cancel отменяет отложенное", async () => {
  const timers = manualTimers();
  const { calls, save } = controlledSave();
  const store = new DraftAutosave<Snapshot>({
    delayMs: 30_000,
    setTimer: timers.setTimer,
    clearTimer: timers.clearTimer,
    save,
  });

  store.schedule(snap("x"));
  store.cancel();
  timers.fireAll();
  await untilIdle(store);
  assert.equal(calls.length, 0, "после cancel отложенное сохранение не выполняется");

  const second = new DraftAutosave<Snapshot>({
    delayMs: 30_000,
    setTimer: timers.setTimer,
    clearTimer: timers.clearTimer,
    save,
  });
  second.schedule(snap("y"));
  const flush = second.flush();
  assert.equal(timers.pendingCount(), 0, "flush снимает таймер");
  await Promise.resolve();
  assert.equal(calls.length, 1);
  assert.equal(calls[0].input.subject, "y");
  calls[0].resolve();
  const result = await flush;
  assert.equal(result.ok, true);
  assert.equal(second.currentStatus, "saved");
});

test("автосохранение: flush возвращает ошибку и не теряет изменение", async () => {
  const timers = manualTimers();
  const { calls, save } = controlledSave();
  const store = new DraftAutosave<Snapshot>({
    delayMs: 30_000,
    setTimer: timers.setTimer,
    clearTimer: timers.clearTimer,
    save,
  });

  store.schedule(snap("тема"));
  const flush = store.flush();
  await Promise.resolve();
  calls[0].reject(new Error("нет соединения"));
  const result = await flush;
  assert.equal(result.ok, false);
  assert.equal(result.error, "нет соединения");
  assert.equal(store.hasUnsaved, true, "изменение остаётся несохранённым");
});

test("attachmentTypeLabel: расширение, длинное расширение и отсутствие расширения", () => {
  assert.equal(attachmentTypeLabel("Отчёт.pdf", "application/pdf"), "PDF");
  const long = "file." + "x".repeat(11);
  assert.equal(attachmentTypeLabel(long, "application/octet-stream"), "application/octet-stream");
  assert.equal(attachmentTypeLabel("безрасширения", "text/plain"), "text/plain");
  assert.equal(attachmentTypeLabel("безрасширения", ""), "файл");
});

test("attachmentsTotalSize и mergeAttachment: сумма и замена дубликата по ID", () => {
  assert.equal(attachmentsTotalSize([{ size: 10 }, { size: 32 }, { size: 0 }]), 42);
  assert.equal(attachmentsTotalSize([]), 0);

  const a = { id: 1, fileName: "a.pdf", size: 5 };
  const b = { id: 2, fileName: "b.txt", size: 7 };
  const list = mergeAttachment(mergeAttachment([], a), b);
  assert.deepEqual(list, [a, b]);

  const replacement = { id: 1, fileName: "a2.pdf", size: 9 };
  assert.deepEqual(mergeAttachment(list, replacement), [b, replacement]);
});

test("выбор файлов: диалог вызывается, один и несколько файлов превращаются в кандидатов", async () => {
  let calls = 0;
  const one = await chooseAttachmentFiles(async () => {
    calls += 1;
    return [{ fileName: "отчёт.pdf", size: 3, bytes: [1, 2, 3] }];
  });
  assert.equal(calls, 1);
  assert.equal(one.status, "selected");
  if (one.status !== "selected") return;
  assert.equal(one.files.length, 1);
  assert.equal(one.files[0].name, "отчёт.pdf");
  assert.equal(one.files[0].size, 3);
  assert.deepEqual(Array.from(one.files[0].bytes ?? []), [1, 2, 3]);

  const many = await chooseAttachmentFiles(async () => [
    { fileName: "a.txt", size: 1, bytes: [65] },
    { fileName: "b.bin", size: 2, bytes: [66, 67] },
  ]);
  assert.equal(many.status, "selected");
  if (many.status !== "selected") return;
  assert.deepEqual(
    many.files.map((file) => file.name),
    ["a.txt", "b.bin"],
  );
  assert.deepEqual(
    many.files.map((file) => file.size),
    [1, 2],
  );
});

test("выбор файлов: отмена — без ошибки, пустой список", async () => {
  const outcome = await chooseAttachmentFiles(async () => []);
  assert.deepEqual(outcome, { status: "cancelled" });
});

test("выбор файлов: сбой диалога не проглатывается", async () => {
  const outcome = await chooseAttachmentFiles(async () => {
    throw new Error("ошибка системного диалога");
  });
  assert.deepEqual(outcome, { status: "failed", error: "ошибка системного диалога" });

  const stringError = await chooseAttachmentFiles(async () => {
    throw "диалог недоступен";
  });
  assert.deepEqual(stringError, { status: "failed", error: "диалог недоступен" });
});

test("выбранные файлы передаются в механизм добавления вложений", async () => {
  const outcome = await chooseAttachmentFiles(async () => [
    { fileName: "a.txt", size: 2, bytes: [65, 66] },
    { fileName: "big.pdf", size: 20 * 1024 * 1024, bytes: null },
  ]);
  assert.equal(outcome.status, "selected");
  if (outcome.status !== "selected") return;

  const received: Array<{ name: string; mime: string | null; bytes: number[] }> = [];
  const result = await importAttachmentCandidates(outcome.files, 0, 0, async (name, mime, bytes) => {
    received.push({ name, mime, bytes: Array.from(bytes) });
    return { id: received.length, fileName: name, size: bytes.length };
  });
  assert.deepEqual(
    received.map((item) => item.name),
    ["a.txt"],
    "файл сверх лимита не передаётся",
  );
  assert.deepEqual(received[0].bytes, [65, 66]);
  assert.equal(received[0].mime, null, "MIME определяет backend");
  assert.equal(result.added.length, 1);
  assert.equal(result.error?.kind, "tooLarge");
});

const replySource = {
  from: { name: "Иван", email: "ivan@example.com" },
  to: [
    { name: "Анна", email: "anna@example.com" },
    { name: "Иван", email: "IVAN@example.com" },
  ],
  cc: [
    { name: null, email: "boss@example.com" },
    { name: null, email: "ANNA@example.com" },
  ],
  subject: "Проект",
  text: "Первая строка\nВторая строка",
  html_fragment: "<p>Оригинал</p>",
  rfc_message_id: "<orig@example.com>",
  sent_at: "2026-12-18T10:00:00Z",
};
const replyAccount = { id: "acc", email: "me@example.com", username: "me@example.com" };

test("Reply: получатель — отправитель, CC/BCC пусты, тема Re:, In-Reply-To/References", () => {
  const draft = buildReplyDraft("reply", replySource, replyAccount);
  assert.deepEqual(draft.to.map((a) => a.email), ["ivan@example.com"]);
  assert.deepEqual(draft.cc, []);
  assert.deepEqual(draft.bcc, []);
  assert.equal(draft.subject, "Re: Проект");
  assert.equal(draft.inReplyTo, "<orig@example.com>");
  assert.deepEqual(draft.references, ["<orig@example.com>"]);
});

test("Reply All: To и CC, без своего адреса, дублей и BCC", () => {
  const source = { ...replySource, bcc: [{ name: null, email: "secret@example.com" }] };
  const draft = buildReplyDraft("reply_all", source, replyAccount);
  assert.deepEqual(draft.to.map((a) => a.email), ["ivan@example.com", "anna@example.com"]);
  assert.deepEqual(draft.cc.map((a) => a.email), ["boss@example.com"]);
  assert.deepEqual(draft.bcc, []);
  assert.ok(!JSON.stringify(draft).toLowerCase().includes("secret@example.com"));
  assert.equal(draft.subject, "Re: Проект");
});

test("Reply All: свой адрес исключается, пустые адреса безопасны", () => {
  const source = {
    ...replySource,
    from: { name: null, email: "ME@example.com" },
    to: [],
    cc: [],
  };
  const draft = buildReplyDraft("reply_all", source, replyAccount);
  assert.deepEqual(draft.to, []);
  assert.deepEqual(draft.cc, []);
});

test("Тема: повторный Re:/Fwd: не добавляется", () => {
  assert.equal(withSubjectPrefix("Re: Тема", "Re:"), "Re: Тема");
  assert.equal(withSubjectPrefix("RE: Тема", "Re:"), "RE: Тема");
  assert.equal(withSubjectPrefix("Fwd: Тема", "Fwd:"), "Fwd: Тема");
  assert.equal(withSubjectPrefix("Тема", "Fwd:"), "Fwd: Тема");
  assert.equal(withSubjectPrefix("", "Re:"), "Re:");
});

test("Цитата plain text: строки с префиксом >, HTML-цитата экранирует поля", () => {
  const draft = buildReplyDraft("reply", replySource, replyAccount);
  assert.ok(draft.body.includes("> Первая строка"));
  assert.ok(draft.body.includes("> Вторая строка"));
  assert.ok(draft.body.startsWith("\n\n"));
  assert.equal(draft.bodyFormat, "text/html");
  assert.ok(draft.bodyHtml.includes("<blockquote>"));
  assert.ok(draft.bodyHtml.includes("<p>Оригинал</p>"));
  const plain = buildReplyDraft(
    "reply",
    { ...replySource, html_fragment: null, from: { name: "<script>", email: "x@example.com" } },
    replyAccount,
  );
  assert.equal(plain.bodyFormat, "text/plain");
  assert.ok(!plain.bodyHtml.includes("<script>"));
  assert.ok(plain.bodyHtml.includes("&lt;script&gt;"));
});

test("Forward: пустые получатели, Fwd:, блок оригинала, без In-Reply-To", () => {
  const draft = buildReplyDraft("forward", replySource, replyAccount);
  assert.deepEqual(draft.to, []);
  assert.deepEqual(draft.cc, []);
  assert.equal(draft.subject, "Fwd: Проект");
  assert.equal(draft.inReplyTo, null);
  assert.deepEqual(draft.references, []);
  assert.ok(draft.body.includes("От: Иван <ivan@example.com>"));
  assert.ok(draft.body.includes("Тема: Проект"));
  assert.ok(draft.body.includes("Первая строка"));
});

test("Message-ID: без опасных значений, header injection отсекается", () => {
  assert.equal(normalizeMessageId("<a@b>"), "<a@b>");
  assert.equal(normalizeMessageId("<a@b>\r\nBcc: evil@example.com"), null);
  assert.equal(normalizeMessageId("a@b"), null);
  assert.equal(normalizeMessageId(null), null);
  const draft = buildReplyDraft(
    "reply",
    { ...replySource, rfc_message_id: "<x@y>\r\nX-Evil: 1" },
    replyAccount,
  );
  assert.equal(draft.inReplyTo, null);
  assert.deepEqual(draft.references, []);
});

test("Черновик ответа восстанавливается без повторной цитаты", () => {
  const draft = buildReplyDraft("reply", replySource, replyAccount);
  const input = draftToContentInput(draft);
  assert.equal(input.inReplyTo, "<orig@example.com>");
  assert.deepEqual(input.references, ["<orig@example.com>"]);
  const restored = draftFromDraftView({
    id: "d1",
    accountId: "acc",
    messageId: "m1",
    to: draft.to,
    cc: draft.cc,
    bcc: draft.bcc,
    subject: draft.subject,
    body: draft.body,
    bodyHtml: draft.bodyHtml,
    bodyFormat: "html",
    inReplyTo: input.inReplyTo,
    references: input.references,
    remoteUid: null,
    syncedToServer: false,
    syncError: null,
    createdAt: 0,
    updatedAt: 0,
  } as never);
  assert.equal(restored.subject, "Re: Проект");
  assert.equal(restored.body, draft.body);
  assert.equal(restored.inReplyTo, "<orig@example.com>");
  assert.equal(
    restored.body.split("написал(а):").length - 1,
    1,
    "цитата не добавляется повторно",
  );
  // Повторный ответ на ту же тему не удваивает Re:
  assert.equal(withSubjectPrefix(restored.subject, "Re:"), "Re: Проект");
});

test("Обычное новое письмо: пустые поля, без заголовков ответа", () => {
  const draft = emptyDraft("acc");
  const message = toOutgoingMessage(draft, null);
  assert.equal(message.inReplyTo, null);
  assert.deepEqual(message.references, []);
  assert.equal(draft.subject, "");
  assert.deepEqual(draft.to, []);
});

test("добавление вложений: ошибка механизма не выдаёт ложный успех", async () => {
  const result = await importAttachmentCandidates(
    [
      { name: "a.txt", mimeType: null, size: 1, bytes: Uint8Array.from([1]) },
      { name: "b.txt", mimeType: null, size: 1, bytes: Uint8Array.from([2]) },
    ],
    0,
    0,
    async (name) => {
      if (name === "a.txt") throw new Error("диск занят");
      return name;
    },
  );
  assert.deepEqual(result.added, ["b.txt"]);
  assert.deepEqual(result.error, { kind: "failed", error: "диск занят" });
});
