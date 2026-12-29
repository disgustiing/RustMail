import assert from "node:assert/strict";
import { test } from "node:test";

import {
  buildFolderTree,
  detectDelimiter,
  folderLabel,
  visibleFolderRows,
} from "../src/lib/folderTree.ts";
import type { AccountMailbox } from "../src/lib/types.ts";

function mb(
  id: number,
  name: string,
  role: AccountMailbox["role"] = "custom",
  delimiter: string | null = "/",
): AccountMailbox {
  return {
    id,
    remoteKey: name,
    name,
    role,
    delimiter,
    totalCount: 0,
    unreadCount: 0,
  };
}

test("категории Gmail образуют отдельные представления с теми же ID писем", () => {
  const inbox = mb(1, "INBOX", "inbox", null);
  const promotions = mb(2, "CATEGORY_PROMOTIONS", "custom", null);
  promotions.unreadCount = 3;
  const social = mb(3, "CATEGORY_SOCIAL", "custom", null);
  const tree = buildFolderTree([inbox, promotions, social]);
  assert.equal(tree.length, 2);
  assert.equal(tree[1].label, "Категории Gmail");
  assert.deepEqual(tree[1].children.map((node) => node.label), ["Промоакции", "Соцсети"]);
  assert.equal(tree[1].children[0].mailbox?.id, 2);
  assert.equal(tree[1].children[0].mailbox?.unreadCount, 3);
});

test("delimiter из LIST строит вложенные папки без фиктивных уровней", () => {
  const tree = buildFolderTree([
    mb(1, "INBOX", "inbox", "/"),
    mb(2, "Работа", "custom", "/"),
    mb(3, "Работа/Проекты", "custom", "/"),
    mb(4, "Работа/Проекты/RustMail", "custom", "/"),
    mb(5, "[Gmail]"),
    mb(6, "[Gmail]/Отправленные", "sent", "/"),
  ]);

  assert.equal(tree.length, 3);
  assert.equal(tree[0].label, "Входящие");
  assert.equal(tree[0].title, "INBOX");

  const work = tree[1];
  assert.equal(work.name, "Работа");
  assert.equal(work.mailbox?.id, 2);
  assert.equal(work.children.length, 1);
  assert.equal(work.children[0].name, "Проекты");
  assert.equal(work.children[0].children[0].name, "RustMail");

  // Папка-родитель с собственным письмами остаётся выбираемой и раскрываемой
  const gmail = tree[2];
  assert.equal(gmail.mailbox?.id, 5);
  assert.equal(gmail.children[0].label, "Отправленные");
  assert.equal(gmail.children[0].title, "[Gmail]/Отправленные");

  // Archive показывается как «Архив» только по роли, а не по имени
  assert.equal(folderLabel(mb(20, "Archive", "archive")), "Архив");
  assert.equal(folderLabel(mb(21, "Archive", "custom")), "Archive");
  assert.equal(folderLabel(mb(22, "Архив", "custom")), "Архив");

  // Виртуальная группа без собственной папки появляется только как контейнер
  const virtual = buildFolderTree([
    mb(10, "Проекты/Альфа", "custom", "/"),
    mb(11, "Проекты/Бета", "custom", "/"),
  ]);
  assert.equal(virtual.length, 1);
  assert.equal(virtual[0].name, "Проекты");
  assert.equal(virtual[0].mailbox, null);
  assert.equal(virtual[0].label, "Проекты");
  assert.deepEqual(
    virtual[0].children.map((c) => c.name),
    ["Альфа", "Бета"],
  );

  const rows = visibleFolderRows(tree, new Set());
  assert.equal(rows.length, 6);
  assert.deepEqual(
    rows.map((r) => r.depth),
    [0, 0, 1, 2, 0, 1],
  );
});

test("плоские имена без delimiter не превращают '/' в иерархию", () => {
  const mailboxes = [
    mb(1, "INBOX", "inbox", null),
    mb(2, "Заказы/2026", "custom", null),
    mb(3, "Заказы/2025", "custom", null),
  ];
  assert.equal(detectDelimiter(mailboxes), null);

  const tree = buildFolderTree(mailboxes);
  assert.equal(tree.length, 3);
  assert.ok(tree.every((node) => node.children.length === 0));
  assert.equal(tree[1].name, "Заказы/2026");
  assert.equal(tree[1].label, "Заказы/2026");
});

test("delimiter '.' и '\\\\' учитываются от сервера, а не зашиты как '/'", () => {
  const tree = buildFolderTree([
    mb(1, "Архив.2025", "custom", "."),
    mb(2, "Архив.2025.Квартал 1", "custom", "."),
  ]);
  assert.equal(tree.length, 1);
  assert.equal(tree[0].name, "Архив");
  assert.equal(tree[0].children[0].name, "2025");
  assert.equal(tree[0].children[0].label, "2025");
  assert.equal(tree[0].children[0].title, "Архив.2025");
  assert.equal(tree[0].children[0].children[0].name, "Квартал 1");

  const backslash = buildFolderTree([
    mb(1, "A\\B", "custom", "\\"),
    mb(2, "A\\C", "custom", "\\"),
  ]);
  assert.equal(backslash.length, 1);
  assert.equal(backslash[0].children.length, 2);
});

test("свёрнутая группа скрывает потомков, но сама остаётся видимой", () => {
  const tree = buildFolderTree([
    mb(1, "Работа", "custom", "/"),
    mb(2, "Работа/Проекты", "custom", "/"),
    mb(3, "Личное", "custom", "/"),
  ]);
  const rows = visibleFolderRows(tree, new Set([tree[0].key]));
  assert.deepEqual(
    rows.map((r) => r.node.name),
    ["Работа", "Личное"],
  );
});

test("подписи системных папок берутся из роли, пользовательские не меняются", () => {
  assert.equal(folderLabel({ name: "INBOX", role: "inbox" }), "Входящие");
  assert.equal(folderLabel({ name: "Trash", role: "trash" }), "Корзина");
  assert.equal(folderLabel({ name: "Junk", role: "spam" }), "Спам");
  assert.equal(folderLabel({ name: "Счета", role: "custom" }), "Счета");
});
