<script lang="ts">
  import { onDestroy, onMount, untrack } from "svelte";

  import { openLink } from "../api";
  import {
    createHeightState,
    decideFrameHeight,
    type HeightState,
  } from "../frameSizing";
  import type {
    FrameEventKind,
    FrameHandlerCheck,
    FrameInspection,
    FrameReport,
    MessageFrameApi,
  } from "../types";

  interface Props {
    /** Готовый полный HTML-документ от Rust (`frame_document`). Фронтенд его не собирает. */
    html: string;
    title: string;
    messageId?: number;
    api?: MessageFrameApi | null;
    onreport?: (event: FrameReport) => void;
  }

  let { html, title, messageId, api = $bindable(null), onreport }: Props = $props();

  /** Внутренний пробник живости слушателей. Он подтверждает только собственный
   *  обработчик и не считается доказательством работы перехватчиков событий. */
  const PROBE_EVENT = "rustmail:handler-probe";
  /** Ожидаемый состав слушателей кадра: четыре перехватчика и служебный пробник. */
  const EXPECTED_HANDLERS = 5;
  /** Пометка синтетических событий checkHandlers(): перехватчики обязаны подавить
   *  такое событие, но не открывать ссылку через open_link. */
  const SYNTHETIC_KEY: unique symbol = Symbol("rustmailSynthetic");

  type MarkedEvent = Event & Partial<Record<typeof SYNTHETIC_KEY, boolean>>;

  let frameEl = $state<HTMLIFrameElement | null>(null);
  let documentKey = $state(0);
  /** Пересоздания после «просочившейся» навигации (backstop); обнуляется при смене
   *  документа и вручную, чтобы защита не зацикливалась — не более одной попытки. */
  let backstops = $state(0);
  /** Высота содержимого текущего документа; null — резервный режим (CSS-высота). */
  let frameHeight = $state<number | null>(null);

  /** Наблюдение за размерами содержимого живого документа iframe. Привязано к
   *  документу: отчёт старого документа после пересоздания игнорируется. */
  type Sizing = { doc: Document; observer: ResizeObserver; rafId: number | null };
  let sizing: Sizing | null = null;
  /** Сторож авто-высоты: обрывает петлю «высота iframe → вьюпортная высота письма →
   *  новая высота» и переводит кадр в резервный режим с прокруткой. */
  let heightState: HeightState = createHeightState();
  /** Компонент уже уничтожен (быстрое переключение HTML/Текст): все асинхронные
   *  колбэки и наблюдатели обязаны прекратить работу. */
  let destroyed = false;

  /** Реестр фактически установленных слушателей: пара «документ — снятый список». */
  type Installed = { doc: Document; entries: Array<[string, EventListener]> };
  let installed: Installed | null = null;
  let probeSeen = 0;
  /** Html предыдущего запуска $effect: отличает инициализацию от смены пропа. */
  let previousHtml: string | null = null;

  function report(event: FrameReport) {
    onreport?.(event);
  }

  function contentDocument(): Document | null {
    try {
      return frameEl?.contentDocument ?? null;
    } catch {
      return null;
    }
  }

  function contentWindow(): Window | null {
    try {
      return frameEl?.contentWindow ?? null;
    } catch {
      return null;
    }
  }

  /** Высота содержимого документа. Body в standards mode не растягивается на высоту
   *  вьюпорта, поэтому именно его метрики дают усадку при уменьшении письма;
   *  documentElement.scrollHeight — только запасной вариант (он не меньше вьюпорта). */
  function measureDocument(doc: Document): number | null {
    try {
      const root = doc.documentElement;
      const body = doc.body;
      if (!root) return null;
      if (!body) return root.scrollHeight > 0 ? root.scrollHeight : null;
      const rect = body.getBoundingClientRect();
      const style = doc.defaultView?.getComputedStyle(body);
      const marginTop = style ? parseFloat(style.marginTop) || 0 : 0;
      const marginBottom = style ? parseFloat(style.marginBottom) || 0 : 0;
      const height = Math.max(body.scrollHeight, body.offsetHeight, rect.height) + marginTop + marginBottom;
      if (height > 0) return height;
      return root.scrollHeight > 0 ? root.scrollHeight : null;
    } catch {
      return null;
    }
  }

  /** Внутренняя прокрутка iframe выключена только в авто-режиме: иначе полоса
   *  прокрутки меняет ширину документа и высота может «дрожать». */
  function setFrameScrolling(enabled: boolean) {
    if (destroyed || !frameEl) return;
    try {
      frameEl.setAttribute("scrolling", enabled ? "auto" : "no");
    } catch {
      // атрибут не критичен: без него остаётся обычное поведение iframe
    }
  }

  function stopSizing() {
    if (!sizing) return;
    if (sizing.rafId !== null) cancelAnimationFrame(sizing.rafId);
    sizing.observer.disconnect();
    sizing = null;
  }

  function resetFrameHeight() {
    heightState = createHeightState();
    if (!destroyed) frameHeight = null;
    setFrameScrolling(true);
  }

  function applyHeight(doc: Document) {
    if (destroyed || !sizing || sizing.doc !== doc || contentDocument() !== doc) return;
    const measured = measureDocument(doc);
    if (measured === null || !Number.isFinite(measured) || measured <= 0) {
      resetFrameHeight();
      return;
    }
    const decision = decideFrameHeight(heightState, measured);
    heightState = decision.state;
    if (decision.height === null) {
      // Измерение нестабильно: авто-высота выключается, письмо прокручивается
      // внутри кадра. Наблюдатель снимается, чтобы не крутить rAF вхолостую.
      stopSizing();
      resetFrameHeight();
      return;
    }
    setFrameScrolling(false);
    if (frameHeight !== decision.height) frameHeight = decision.height;
  }

  /** Измерение откладывается до следующего кадра и не дублируется: ResizeObserver
   *  может прислать несколько записей подряд, а запись высоты не должна вызывать
   *  синхронный повторный вызов наблюдателя. */
  function scheduleMeasure(doc: Document) {
    if (destroyed || !sizing || sizing.doc !== doc || sizing.rafId !== null) return;
    sizing.rafId = requestAnimationFrame(() => {
      if (destroyed || !sizing) return;
      sizing.rafId = null;
      applyHeight(doc);
    });
  }

  function startSizing(doc: Document | null) {
    stopSizing();
    heightState = createHeightState();
    if (destroyed || !doc || typeof ResizeObserver === "undefined") {
      resetFrameHeight();
      return;
    }
    try {
      const observer = new ResizeObserver(() => scheduleMeasure(doc));
      observer.observe(doc.documentElement);
      if (doc.body) observer.observe(doc.body);
      sizing = { doc, observer, rafId: null };
      applyHeight(doc);
    } catch {
      stopSizing();
      resetFrameHeight();
    }
  }

  function readHref(): string {
    try {
      return contentWindow()?.location.href ?? "(нет доступа)";
    } catch {
      return "(нет доступа: другой источник)";
    }
  }

  /** Адрес кадра не читается: это не навигация, и пересоздавать кадр по нему нельзя —
   *  иначе «загрузка → проверка → пересоздание» зациклится. */
  function hrefIsOpaque(href: string): boolean {
    return href === "" || href === "—" || href.startsWith("(");
  }

  function readCsp(doc: Document | null): string | null {
    if (!doc) return null;
    try {
      return doc.querySelector('meta[http-equiv="Content-Security-Policy"]')?.getAttribute("content") ?? null;
    } catch {
      return null;
    }
  }

  function onProbe() {
    if (destroyed) return;
    probeSeen += 1;
  }

  function isSynthetic(event: Event): boolean {
    return (event as MarkedEvent)[SYNTHETIC_KEY] === true;
  }

  /** Единственный IPC-вызов компонента: адрес проверяет Rust, он же спрашивает
   *  подтверждение. Ошибка передаётся наружу как есть (`unknown`) — разбирает её
   *  вызывающий, компонент её не глотает. */
  async function ask(href: string) {
    const id = messageId;
    try {
      const outcome = await openLink(href, id);
      report({ type: outcome.decision === "opened" ? "opened" : "cancelled", href: outcome.href });
    } catch (error) {
      report({ type: "rejected", href, error });
    }
  }

  /** Перехват ссылок письма. Слушатели стоят в capture-фазе, поэтому событие
   *  подавляется раньше, чем до него дойдёт разметка письма. */
  function onNavigate(event: Event) {
    const target = event.target as Element | null;
    const anchor = target?.closest?.("a[href]") ?? null;
    if (!anchor) return;

    event.preventDefault();
    event.stopPropagation();

    const href = anchor.getAttribute("href") ?? "";

    // checkHandlers(): событие уже подавлено, open_link для него не вызывается и
    // наружу оно не отдаётся как действие пользователя.
    if (isSynthetic(event)) return;

    if (event.type === "contextmenu") {
      // Контекстное меню кадра полностью подавлено; ссылка при этом не открывается.
      report({ type: "navigate", kind: "contextmenu", href });
      return;
    }

    const kind: FrameEventKind = event.type === "auxclick" ? "auxclick" : "click";
    report({ type: "navigate", kind, href });
    void ask(href);
  }

  function onSubmit(event: Event) {
    // Отправка формы из письма наружу не уходит: только подавление действия.
    event.preventDefault();
    if (isSynthetic(event)) return;
    report({ type: "submit" });
  }

  function buildEntries(): Array<[string, EventListener]> {
    return [
      ["click", onNavigate],
      ["auxclick", onNavigate],
      ["contextmenu", onNavigate],
      ["submit", onSubmit],
      [PROBE_EVENT, onProbe],
    ];
  }

  function attach() {
    if (destroyed) return;
    const doc = contentDocument();
    if (!doc) {
      report({ type: "unavailable", reason: "contentDocument недоступен — слушатели не навешаны" });
      return;
    }
    if (installed?.doc === doc) return; // на этот документ уже навешано
    detach(); // снять всё с прежнего документа, если что-то осталось
    const entries = buildEntries();
    for (const [type, handler] of entries) doc.addEventListener(type, handler, true);
    installed = { doc, entries };
    probeSeen = 0;
    doc.dispatchEvent(new Event(PROBE_EVENT));
    if (probeSeen === 0) {
      // Слушатели не живут: реестр не должен показывать то, чего нет.
      detach();
      report({ type: "unavailable", reason: "слушатели не отозвались на пробник" });
      return;
    }
    if (entries.length !== EXPECTED_HANDLERS) {
      detach();
      report({
        type: "unavailable",
        reason: `ожидалось ${EXPECTED_HANDLERS} слушателей, навешано ${entries.length}`,
      });
      return;
    }
    report({ type: "attach", handlers: entries.length });
  }

  function detach() {
    stopSizing();
    resetFrameHeight();
    if (!installed) return;
    for (const [type, handler] of installed.entries) {
      installed.doc.removeEventListener(type, handler, true);
    }
    installed = null;
    probeSeen = 0;
  }

  /** Единственный путь смены документа — {#key documentKey}: живой iframe никогда
   *  не получает новое значение srcdoc, атрибут задаётся при создании элемента. */
  function recreate(reason: "document" | "manual" | "backstop") {
    detach(); // cleanup строго до пересоздания
    if (reason !== "backstop") backstops = 0;
    documentKey += 1;
    report({ type: "recreated", reason });
  }

  function onFrameLoad() {
    // Событие загрузки могло прийти уже после переключения на «Текст»:
    // уничтоженный компонент не навешивает слушатели и не запускает измерения.
    if (destroyed) return;
    const doc = contentDocument();
    const href = readHref();
    const handlers = () =>
      installed?.doc === doc && doc !== null ? installed.entries.length : 0;

    if (hrefIsOpaque(href)) {
      // Прочитать адрес нельзя — но документ есть, слушатели навешивать нужно.
      attach();
      startSizing(doc);
      report({ type: "load", href: null, hasDocument: doc !== null, handlers: handlers(), csp: readCsp(doc) });
      return;
    }
    if (href !== "about:srcdoc") {
      if (backstops >= 1) {
        report({ type: "backstop-stop", href });
        return;
      }
      backstops += 1;
      recreate("backstop");
      return;
    }
    attach();
    startSizing(doc);
    report({ type: "load", href, hasDocument: doc !== null, handlers: handlers(), csp: readCsp(doc) });
  }

  function inspect(): FrameInspection {
    const doc = contentDocument();
    const href = readHref();
    return {
      href: doc === null ? "(нет доступа)" : href || "(пусто)",
      hasDocument: doc !== null,
      sandbox: frameEl?.getAttribute("sandbox") ?? "",
      csp: readCsp(doc),
      handlers: installed?.doc === doc && doc !== null ? installed.entries.length : 0,
      recreations: backstops,
    };
  }

  function readWindowFlag(name: string): boolean | null {
    const win = contentWindow();
    if (!win) return null;
    try {
      const value = (win as unknown as Record<string, unknown>)[name];
      return typeof value === "boolean" ? value : null;
    } catch {
      return null;
    }
  }

  function syntheticEvent(kind: FrameEventKind): Event {
    if (kind === "submit") {
      return new Event("submit", { bubbles: true, cancelable: true });
    }
    return new MouseEvent(kind, {
      bubbles: true,
      cancelable: true,
      button: kind === "auxclick" ? 1 : 0,
    });
  }

  function checkTarget(doc: Document, kind: FrameEventKind): EventTarget | null {
    if (kind === "submit") {
      return doc.querySelector("form") ?? doc.body ?? doc;
    }
    // Перехватчик срабатывает только внутри a[href], поэтому событие отправляется туда.
    return doc.querySelector("a[href]") ?? doc.body ?? doc;
  }

  /** Функциональная проверка: на живой документ кадра отправляются четыре реальных
   *  события с пометкой SYNTHETIC_KEY. Результат по каждому — «перехватчик дошёл
   *  до события и подавил действие» (defaultPrevented), плюс признак того, что
   *  проверка вызвала переход. События помечены как синтетические: перехватчик
   *  подавляет их, но не открывает ссылку и не сообщает о них наружу. Это проверка
   *  кода, а не ручной тест настоящего взаимодействия с письмом: реальные клик,
   *  средняя кнопка, контекстное меню и отправка формы ею не покрыты. */
  function checkHandlers(): FrameHandlerCheck {
    const result: FrameHandlerCheck = {
      click: false,
      auxclick: false,
      contextmenu: false,
      submit: false,
      navigated: false,
    };
    const doc = contentDocument();
    if (!doc) return result;
    const startHref = readHref();
    const startBackstops = backstops;
    const kinds: FrameEventKind[] = ["click", "auxclick", "contextmenu", "submit"];
    for (const kind of kinds) {
      const target = checkTarget(doc, kind);
      if (!target) continue;
      const event = syntheticEvent(kind);
      (event as MarkedEvent)[SYNTHETIC_KEY] = true;
      target.dispatchEvent(event);
      result[kind] = event.defaultPrevented;
    }
    const nowHref = readHref();
    const navigatedHref = !hrefIsOpaque(nowHref) && nowHref !== "about:srcdoc" && nowHref !== startHref;
    result.navigated = navigatedHref || backstops > startBackstops;
    return result;
  }

  function reset() {
    // Диагностическое состояние без перезагрузки кадра.
    probeSeen = 0;
    backstops = 0;
  }

  // Смена html: первый запуск эффекта — инициализация (кадр уже создан с этим html
  // через untrack), пересоздания нет; последующие — пересоздание через {#key}.
  $effect(() => {
    if (destroyed) return;
    const current = html;
    if (previousHtml === null) {
      previousHtml = current;
      return;
    }
    if (current === previousHtml) return;
    previousHtml = current;
    recreate("document");
  });

  onMount(() => {
    api = {
      inspect,
      readWindowFlag,
      checkHandlers,
      recreate: () => recreate("manual"),
      reset,
    };
    return () => {
      api = null;
    };
  });

  onDestroy(() => {
    destroyed = true;
    detach();
    api = null;
  });
</script>

<div class="frame">
  {#key documentKey}
    <iframe
      bind:this={frameEl}
      class:sized={frameHeight !== null}
      style={frameHeight !== null ? `height: ${frameHeight}px;` : undefined}
      title={title}
      srcdoc={untrack(() => html)}
      sandbox="allow-same-origin"
      onload={onFrameLoad}
    ></iframe>
  {/key}
</div>

<style>
  .frame {
    display: flex;
    flex: 1 1 auto;
    width: 100%;
    min-width: 0;
    min-height: 200px;
    background: #ffffff;
    overflow-x: hidden;
    overflow-y: auto;
  }

  iframe {
    flex: 1;
    min-height: 200px;
    width: 100%;
    max-width: 100%;
    border: 0;
    background: #ffffff;
  }

  iframe.sized {
    flex: none;
  }

  /* Фокус на кадре виден, когда пользователь переходит по Tab к ссылке письма. */
  iframe:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: -2px;
  }
</style>
