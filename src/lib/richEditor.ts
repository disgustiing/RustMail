/**
 * Состояние форматирования WYSIWYG-редактора. Чистая логика (сводка по цепочкам
 * тегов) отделена от DOM, чтобы её можно было проверить без браузера; DOM-обёртка
 * `collectTagChains` только собирает цепочки предков выделенных узлов.
 */

export type EditorFormat =
  | "bold"
  | "italic"
  | "underline"
  | "strikeThrough"
  | "bulletList"
  | "numberedList";

export type FormatState = "off" | "on" | "mixed";

export type FormatStates = Record<EditorFormat, FormatState>;

export const EDITOR_FORMATS: EditorFormat[] = [
  "bold",
  "italic",
  "underline",
  "strikeThrough",
  "bulletList",
  "numberedList",
];

/** Теги, которыми `execCommand` (styleWithCSS=false) выражает формат. */
const FORMAT_TAGS: Record<EditorFormat, Set<string>> = {
  bold: new Set(["b", "strong"]),
  italic: new Set(["i", "em"]),
  underline: new Set(["u", "ins"]),
  strikeThrough: new Set(["s", "strike", "del"]),
  bulletList: new Set(["ul"]),
  numberedList: new Set(["ol"]),
};

/** Команда `document.execCommand`/`queryCommandState` для каждого формата. */
export const COMMAND_FOR_FORMAT: Record<EditorFormat, string> = {
  bold: "bold",
  italic: "italic",
  underline: "underline",
  strikeThrough: "strikeThrough",
  bulletList: "insertUnorderedList",
  numberedList: "insertOrderedList",
};

export function emptyFormatStates(): FormatStates {
  return {
    bold: "off",
    italic: "off",
    underline: "off",
    strikeThrough: "off",
    bulletList: "off",
    numberedList: "off",
  };
}

export function chainHasFormat(chain: string[], format: EditorFormat): boolean {
  const tags = FORMAT_TAGS[format];
  return chain.some((tag) => tags.has(tag.toLowerCase()));
}

/**
 * Сводит цепочки предков (по одной на выделенный текстовый узел, без корневого
 * редактора) в состояние каждой кнопки: `on` — формат у всего выделения,
 * `off` — ни у одного фрагмента, `mixed` — у части выделения.
 */
export function summarizeFormats(chains: string[][]): FormatStates {
  const result = emptyFormatStates();
  if (chains.length === 0) return result;
  for (const format of EDITOR_FORMATS) {
    let hits = 0;
    for (const chain of chains) {
      if (chainHasFormat(chain, format)) hits++;
    }
    result[format] = hits === 0 ? "off" : hits === chains.length ? "on" : "mixed";
  }
  return result;
}

const MAX_NODES = 300;

/**
 * Состояние кнопок при схлопнутом курсоре. Браузер (`queryCommandState`)
 * сообщает, применяется ли формат к следующему вводимому тексту — даже когда
 * в DOM у позиции курсора ещё нет соответствующего тега. Флаг для формата
 * не передан (или ложен) — формат неактивен.
 */
export function summarizeCommandStates(
  flags: Partial<Record<EditorFormat, boolean>>,
): FormatStates {
  const result = emptyFormatStates();
  for (const format of EDITOR_FORMATS) {
    result[format] = flags[format] ? "on" : "off";
  }
  return result;
}

/**
 * Явное намерение форматирования для следующего вводимого текста при
 * схлопнутом курсоре: каждый модификатор хранится независимо (`true` —
 * включён, `false` — явно выключен, ключа нет — действует состояние DOM).
 */
export type FormatIntent = Partial<Record<EditorFormat, boolean>>;

export interface CaretPosition {
  node: unknown;
  offset: number;
}

export function sameCaret(a: CaretPosition | null, b: CaretPosition | null): boolean {
  if (!a || !b) return a === b;
  return a.node === b.node && a.offset === b.offset;
}

/** Текущее состояние формата: намерение пользователя важнее DOM. */
export function effectiveFormatOn(
  intent: FormatIntent,
  domStates: FormatStates,
  format: EditorFormat,
): boolean {
  const pending = intent[format];
  if (pending !== undefined) return pending;
  return domStates[format] === "on";
}

/**
 * Переключает только один модификатор, не затрагивая остальные записи intent.
 */
export function toggleFormatIntent(
  intent: FormatIntent,
  domStates: FormatStates,
  format: EditorFormat,
): FormatIntent {
  const next = !effectiveFormatOn(intent, domStates, format);
  return { ...intent, [format]: next };
}

/**
 * Итоговое визуальное состояние кнопок: при схлопнутом курсоре намерение
 * перекрывает DOM по каждому формату независимо; при выделении — только DOM.
 */
export function mergeFormatStates(
  domStates: FormatStates,
  intent: FormatIntent,
  collapsed: boolean,
): FormatStates {
  if (!collapsed) return { ...domStates };
  const result = { ...domStates };
  for (const format of EDITOR_FORMATS) {
    const pending = intent[format];
    if (pending !== undefined) result[format] = pending ? "on" : "off";
  }
  return result;
}

/**
 * Собирает для каждой позиции выделения цепочку имён тегов-предков до `root`
 * (сам `root` не включается). При схлопнутом курсоре — одна цепочка от
 * `startContainer`. Тяжёлые выделения ограничены `MAX_NODES` узлами.
 */
export function collectTagChains(range: Range | null, root: HTMLElement): string[][] {
  if (!range) return [];
  const chains: string[][] = [];
  const pushChain = (node: Node | null) => {
    if (!node) return;
    const chain: string[] = [];
    let current: Node | null = node;
    while (current && current !== root) {
      if (current.nodeType === 1) chain.push((current as Element).tagName.toLowerCase());
      current = current.parentNode;
    }
    chains.push(chain);
  };

  if (range.collapsed) {
    pushChain(range.startContainer);
    return chains;
  }

  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  let node: Node | null = walker.nextNode();
  while (node && chains.length < MAX_NODES) {
    if ((node.nodeValue ?? "").length > 0 && range.intersectsNode(node)) {
      pushChain(node);
    }
    node = walker.nextNode();
  }
  if (chains.length === 0) pushChain(range.commonAncestorContainer);
  return chains;
}
