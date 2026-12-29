/** Иерархия папок по delimiter сервера и special-use ролям. */

import { t, type MessageKey } from "./i18n.ts";
import type { AccountMailbox, MailboxRole } from "./types";

export interface FolderNode {
  /** Стабильный ключ строки (id папки или путь виртуальной группы). */
  key: string;
  /** Имя сегмента в иерархии (без пути). */
  name: string;
  /** Подпись для интерфейса: системные папки — по роли, остальные — по имени. */
  label: string;
  /** Полное оригинальное имя папки для подсказки и IMAP-запросов. */
  title: string;
  mailbox: AccountMailbox | null;
  children: FolderNode[];
}

export interface FolderRow {
  node: FolderNode;
  depth: number;
}

const ROLE_KEYS: Partial<Record<MailboxRole, MessageKey>> = {
  inbox: "folder.inbox",
  sent: "folder.sent",
  drafts: "folder.drafts",
  trash: "folder.trash",
  spam: "folder.spam",
  archive: "folder.archive",
  all: "folder.all",
};

const GMAIL_CATEGORY_LABELS: Record<string, string> = {
  CATEGORY_PERSONAL: "Основные",
  CATEGORY_PROMOTIONS: "Промоакции",
  CATEGORY_SOCIAL: "Соцсети",
  CATEGORY_UPDATES: "Обновления",
  CATEGORY_FORUMS: "Форумы",
};

/**
 * Проверенные сопоставления оригинальных английских имён папок (Mail.ru и
 * других серверов без special-use). Только для отображения: на сервере имя
 * не меняется. Архив сюда не входит: его метка берётся из роли `archive`,
 * которую backend определяет по SPECIAL-USE или безопасному fallback.
 */
const KNOWN_NAME_KEYS: Record<string, MessageKey> = {
  inbox: "folder.inbox",
  "sent items": "folder.sent",
  "sent mail": "folder.sent",
  sent: "folder.sent",
  drafts: "folder.drafts",
  draft: "folder.drafts",
  spam: "folder.spam",
  "junk e-mail": "folder.spam",
  junk: "folder.spam",
  trash: "folder.trash",
  deleted: "folder.trash",
  "deleted items": "folder.trash",
  "all mail": "folder.all",
  social: "folder.social",
  newsletters: "folder.newsletters",
  news: "folder.news",
  receipts: "folder.receipts",
};

export function knownFolderLabel(name: string): string | null {
  const key = KNOWN_NAME_KEYS[name.trim().toLowerCase()];
  return key ? t(key) : null;
}

export function folderLabel(
  mailbox: Pick<AccountMailbox, "name" | "role">,
  segment: string = mailbox.name,
): string {
  const roleKey = ROLE_KEYS[mailbox.role];
  if (roleKey) return t(roleKey);
  return knownFolderLabel(segment) ?? segment;
}

/** Берёт разделитель иерархии из LIST; если сервер вернул плоские имена
 * (delimiter пуст или отсутствует), иерархия не строится. */
export function detectDelimiter(mailboxes: AccountMailbox[]): string | null {
  for (const mailbox of mailboxes) {
    if (typeof mailbox.delimiter === "string" && mailbox.delimiter.length > 0) {
      return mailbox.delimiter;
    }
  }
  return null;
}

export function buildFolderTree(mailboxes: AccountMailbox[]): FolderNode[] {
  const delimiter = detectDelimiter(mailboxes);
  const roots: FolderNode[] = [];
  const byPath = new Map<string, FolderNode>();
  const categories: FolderNode[] = [];

  for (const mailbox of mailboxes) {
    if (GMAIL_CATEGORY_LABELS[mailbox.remoteKey]) {
      categories.push({
        key: `m:${mailbox.id}`,
        name: mailbox.name,
        label: GMAIL_CATEGORY_LABELS[mailbox.remoteKey] ?? folderLabel(mailbox),
        title: mailbox.name,
        mailbox,
        children: [],
      });
      continue;
    }
    const segments = delimiter
      ? mailbox.name.split(delimiter).filter((segment) => segment.length > 0)
      : [mailbox.name];
    if (segments.length === 0) segments.push(mailbox.name);

    const path: string[] = [];
    let siblings = roots;
    let node: FolderNode | null = null;

    for (const segment of segments) {
      path.push(segment);
      const pathKey = `p:${path.join("\u0000")}`;
      let current = byPath.get(pathKey);
      if (!current) {
        current = {
          key: pathKey,
          name: segment,
          label: segment,
          title: delimiter ? path.join(delimiter) : mailbox.name,
          mailbox: null,
          children: [],
        };
        byPath.set(pathKey, current);
        siblings.push(current);
      }
      node = current;
      siblings = current.children;
    }

    if (node) {
      node.key = `m:${mailbox.id}`;
      node.mailbox = mailbox;
      node.label = folderLabel(mailbox, node.name);
      node.title = mailbox.name;
    }
  }

  if (categories.length > 0) {
    categories.sort((a, b) => Object.keys(GMAIL_CATEGORY_LABELS).indexOf(a.mailbox!.remoteKey) - Object.keys(GMAIL_CATEGORY_LABELS).indexOf(b.mailbox!.remoteKey));
    roots.push({ key: "g:gmail-categories", name: "Категории Gmail", label: "Категории Gmail", title: "Категории Gmail", mailbox: null, children: categories });
  }
  return roots;
}

/** Плоский список видимых строк с учётом свёрнутых групп. */
export function visibleFolderRows(
  nodes: FolderNode[],
  collapsed: ReadonlySet<string>,
): FolderRow[] {
  const rows: FolderRow[] = [];
  const walk = (list: FolderNode[], depth: number) => {
    for (const node of list) {
      rows.push({ node, depth });
      if (!collapsed.has(node.key) && node.children.length > 0) {
        walk(node.children, depth + 1);
      }
    }
  };
  walk(nodes, 0);
  return rows;
}
