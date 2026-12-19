<script lang="ts">
  import { onDestroy, onMount } from "svelte";

  import MessageFrame from "./MessageFrame.svelte";
  import { getLinkSpikeFixture } from "../api";
  import { t } from "../i18n";
  import type { FrameHandlerCheck, FrameReport, LinkSpikeFixture, MessageFrameApi } from "../types";

  interface Check {
    name: string;
    ok: boolean | null;
    detail: string;
  }

  interface LogEntry {
    id: number;
    text: string;
  }

  let { onclose }: { onclose: () => void } = $props();

  let fixture = $state<LinkSpikeFixture | null>(null);
  let fixtureError = $state<string | null>(null);

  /** Публичный API кадра (bind:api): LinkSpike сам iframe не создаёт и обработчиков не вешает. */
  let frameApi = $state<MessageFrameApi | null>(null);

  let frameHref = $state("—");
  let hasDocument = $state<boolean | null>(null);
  let sandboxAttr = $state("");
  let scriptRan = $state<boolean | null>(null);
  let onclickRan = $state<boolean | null>(null);
  /** Registry-сигнал: число слушателей на текущем contentDocument (из inspect()/отчётов). */
  let handlerCount = $state(0);
  /** Поколения документа кадра: recreated растит docGeneration и сбрасывает attachGeneration,
   *  attach подтверждает текущее поколение, unavailable его сбрасывает. Старый attach
   *  новое поколение подтверждать не может. */
  let docGeneration = $state(0);
  let attachGeneration = $state<number | null>(null);
  /** Пересоздания после «просочившейся» навигации (по данным inspect()). */
  let recreations = $state(0);
  /** Результат последней функциональной проверки обработчиков (checkHandlers()). */
  let handlerCheck = $state<FrameHandlerCheck | null>(null);
  /** Поколение документа, на котором получен handlerCheck: результат действует только
   *  для него. Смена поколения (recreated/unavailable) обнуляет и результат, и метку. */
  let handlerCheckGeneration = $state<number | null>(null);
  /** Итог последнего auxclick: `null` — не проверялся/не определён, `false` — кадр остался
   *  на месте, `true` — навигация подтвердилась (отчётом backstop или уходом с about:srcdoc). */
  let auxclickNavigation = $state<boolean | null>(null);
  let auxclickHref = $state("—");

  let log = $state<LogEntry[]>([]);
  let sequence = 0;

  const counters = $state({
    click: 0,
    auxclick: 0,
    contextmenu: 0,
    submit: 0,
    opened: 0,
    cancelled: 0,
    rejected: 0,
  });

  // --- Состояние проверки auxclick (lifecycle таймера) ---
  /** Единственный handle таймера: перед новым запуском предыдущий снимается. */
  let auxclickTimer: ReturnType<typeof setTimeout> | null = null;
  /** Токен запуска: устаревший callback по несовпадению выходит. */
  let auxclickRun = 0;
  /** Проверка отменена (manual/document recreate или unavailable в течение 300 мс). */
  let auxclickCancelled = false;
  /** Номер запуска, в котором получен отчёт recreated reason "backstop" — самостоятельное
   *  доказательство навигации. Не сбрасывается ни attach, ни manual/document recreate,
   *  ни новым auxclick; единственная точка сброса — reload(). */
  let auxclickBackstopRun = $state<number | null>(null);
  /** reload() ждёт загрузки нового документа: до первого `load` отчёты считаются
   *  неопределёнными (запоздавшие события старого iframe), backstop не фиксируется.
   *  Снимается только отчётом `load`; unavailable/manual/attach доказательством загрузки
   *  не являются. */
  let auxclickReloadPending = $state(false);
  /** destroyed: после него состояние и журнал не меняются. */
  let destroyed = false;

  function record(text: string) {
    if (destroyed) return;
    sequence += 1;
    log = [{ id: sequence, text }, ...log].slice(0, 40);
  }

  function describe(error: unknown): string {
    if (typeof error === "string") return error;
    if (error && typeof error === "object") {
      const value = error as { message?: unknown; code?: unknown };
      if (typeof value.message === "string") {
        return typeof value.code === "string"
          ? `${value.code}: ${value.message}`
          : value.message;
      }
    }
    return "неизвестная ошибка";
  }

  /** Адрес кадра не читается: это не навигация. */
  function hrefIsOpaque(href: string): boolean {
    return href === "—" || href.startsWith("(");
  }

  /** Снимок кадра через публичный API; состояние диагностики обновляет, журнал не пишет. */
  function snapshot(): void {
    const inspection = frameApi?.inspect() ?? null;
    if (!inspection) {
      hasDocument = false;
      return;
    }
    frameHref = inspection.href;
    hasDocument = inspection.hasDocument;
    sandboxAttr = inspection.sandbox;
    handlerCount = inspection.handlers;
    recreations = inspection.recreations;
  }

  /** Кнопка «Проверить документ»: снимок кадра + флаги окна письма. */
  function inspectNow() {
    snapshot();
    scriptRan = frameApi?.readWindowFlag("__spikeScriptRan") ?? null;
    onclickRan = frameApi?.readWindowFlag("__spikeOnclickRan") ?? null;
    record(
      `проверка: document=${hasDocument ? "есть" : "нет"}, href=${frameHref}, ` +
        `script=${scriptRan === null ? "нет доступа" : scriptRan ? "выполнен" : "не выполнен"}, ` +
        `onclick=${onclickRan === null ? "нет доступа" : onclickRan ? "выполнен" : "не выполнен"}, ` +
        `слушателей=${handlerCount}`,
    );
  }

  /** Кнопка «Проверить обработчики»: третий сигнал критерия №5 — синтетические события. */
  function checkHandlersNow() {
    const result = frameApi?.checkHandlers() ?? null;
    if (!result) {
      record("проверка обработчиков: кадр недоступен");
      return;
    }
    handlerCheck = result;
    handlerCheckGeneration = docGeneration;
    const all = result.click && result.auxclick && result.contextmenu && result.submit;
    record(
      `проверка обработчиков: click=${result.click ? "да" : "нет"}, ` +
        `auxclick=${result.auxclick ? "да" : "нет"}, contextmenu=${result.contextmenu ? "да" : "нет"}, ` +
        `submit=${result.submit ? "да" : "нет"}, переход=${result.navigated ? "был" : "нет"}` +
        (all && !result.navigated ? " — все перехвачены" : all ? " — была навигация" : " — есть пропуски"),
    );
  }

  /** Кнопка «Пересоздать кадр»: ручное пересоздание + сброс диагностики. */
  function reload() {
    counters.click = 0;
    counters.auxclick = 0;
    counters.contextmenu = 0;
    counters.submit = 0;
    counters.opened = 0;
    counters.cancelled = 0;
    counters.rejected = 0;
    handlerCount = 0;
    handlerCheck = null;
    handlerCheckGeneration = null;
    recreations = 0;
    auxclickNavigation = null;
    auxclickBackstopRun = null;
    auxclickHref = "—";
    auxclickReloadPending = true;
    frameApi?.recreate("manual");
    record("кадр пересоздан");
  }

  /** Кнопка «Сбросить счётчики кадра»: диагностическое состояние MessageFrame без перезагрузки. */
  function resetFrame() {
    frameApi?.reset();
    record("счётчики кадра сброшены");
  }

  // --- Проверка исхода auxclick ---

  function startAuxclickCheck(href: string) {
    if (destroyed) return;
    if (auxclickTimer !== null) clearTimeout(auxclickTimer);
    auxclickRun += 1;
    const run = auxclickRun;
    // Снимок до задержки: навигация средней кнопкой стартует асинхронно, сразу после
    // auxclick адрес ещё прежний.
    snapshot();
    auxclickCancelled = false;
    auxclickTimer = setTimeout(() => finishAuxclickCheck(run), 300);
    record(`auxclick: проверка запущена, href=${href || "(пустой href)"}`);
  }

  function finishAuxclickCheck(run: number) {
    // Устаревший callback или уничтоженный компонент: состояние не трогаем — иначе
    // обнулился бы handle таймера более нового запуска.
    if (destroyed || run !== auxclickRun) return;
    auxclickTimer = null;
    snapshot();
    auxclickHref = frameHref;
    if (auxclickBackstopRun === run) {
      // Приоритет 1: отчёт recreated reason "backstop" — провал, независимо от того,
      // что inspect() показывает сейчас (в т.ч. после последующего manual recreate).
      auxclickNavigation = true;
      record(`auxclick: навигация подтверждена отчётом backstop — кадр на ${frameHref}`);
      return;
    }
    if (auxclickCancelled) {
      // Приоритет 2: manual/document recreate или unavailable — отмена, не успех и не провал.
      auxclickNavigation = null;
      record(`auxclick: проверка отменена (кадр сменился во время ожидания), href=${frameHref}`);
      return;
    }
    if (!hasDocument) {
      auxclickNavigation = null;
      record(`auxclick: документ недоступен — результат неопределён, href=${frameHref}`);
      return;
    }
    if (frameHref !== "about:srcdoc" && !hrefIsOpaque(frameHref)) {
      // Ушёл с about:srcdoc — навигация началась.
      auxclickNavigation = true;
      record(`auxclick: навигация обнаружена — кадр на ${frameHref}, пересозданий: ${recreations}`);
      return;
    }
    // Приоритет 3: успех только при актуальном attach текущего поколения.
    if (attachGeneration !== null && attachGeneration === docGeneration) {
      auxclickNavigation = false;
      record(`auxclick: переход не начался, кадр остался ${frameHref}`);
      return;
    }
    // Приоритет 4: прочие неоднозначные состояния — отмена.
    auxclickNavigation = null;
    record(
      `auxclick: состояние неоднозначно (attach=${String(attachGeneration)}, ` +
        `поколение=${String(docGeneration)}) — результат не определён`,
    );
  }

  /** Единственная точка получения событий от MessageFrame. */
  function handleReport(event: FrameReport) {
    if (destroyed) return;
    switch (event.type) {
      case "load":
        auxclickReloadPending = false;
        frameHref = event.href ?? frameHref;
        hasDocument = event.hasDocument;
        handlerCount = event.handlers;
        record(
          `загрузка кадра: href=${event.href ?? "(нет доступа)"}, ` +
            `document=${event.hasDocument ? "есть" : "нет"}, слушателей=${event.handlers}`,
        );
        break;
      case "attach":
        handlerCount = event.handlers;
        attachGeneration = docGeneration;
        record(`слушатели навешаны: ${event.handlers}`);
        break;
      case "unavailable":
        attachGeneration = null;
        handlerCount = 0;
        handlerCheck = null;
        handlerCheckGeneration = null;
        if (auxclickTimer !== null) auxclickCancelled = true;
        record(`перехват недоступен: ${event.reason}`);
        break;
      case "navigate":
        if (event.kind === "contextmenu") {
          counters.contextmenu += 1;
          record(`contextmenu по ссылке: меню подавлено, переход не начат (${event.href})`);
          break;
        }
        if (event.kind === "auxclick") {
          counters.auxclick += 1;
          record(`auxclick по ссылке ${event.href || "(пустой href)"}`);
          startAuxclickCheck(event.href);
        } else {
          counters.click += 1;
          record(`click по ссылке ${event.href || "(пустой href)"}`);
        }
        break;
      case "submit":
        counters.submit += 1;
        record("submit формы из письма подавлен");
        break;
      case "opened":
        counters.opened += 1;
        record(`открыто → ${event.href}`);
        break;
      case "cancelled":
        counters.cancelled += 1;
        record(`пользователь отменил → ${event.href}`);
        break;
      case "rejected":
        counters.rejected += 1;
        record(`отклонено в Rust — ${describe(event.error)}`);
        break;
      case "recreated":
        docGeneration += 1;
        attachGeneration = null;
        // Результат функциональной проверки относился к прошлому документу.
        handlerCheck = null;
        handlerCheckGeneration = null;
        if (event.reason === "backstop") {
          recreations += 1;
          if (auxclickReloadPending) {
            // После reload() запоздавший отчёт старого iframe неотличим от настоящего:
            // документ ещё не подтверждён загрузкой, метку не ставим.
            record("backstop до первой загрузки после reload — игнорирую (возможно, старый кадр)");
          } else {
            // Отчёт backstop — самостоятельное доказательство навигации: метка привязывает
            // его к текущему запуску и не сбрасывается ничем до reload().
            auxclickBackstopRun = auxclickRun;
          }
          record(`backstop: кадр ушёл с about:srcdoc, пересоздаю его`);
        } else {
          recreations = 0;
          if (auxclickTimer !== null) auxclickCancelled = true;
          record(
            event.reason === "manual"
              ? "кадр пересоздан вручную"
              : "кадр пересоздан: сменился HTML-документ",
          );
        }
        break;
      case "backstop-stop":
        // Только журнал: сам по себе вердикт не меняет.
        record(`backstop: кадр снова ушёл на ${event.href}, пересоздание остановлено`);
        break;
    }
  }

  onMount(async () => {
    try {
      fixture = await getLinkSpikeFixture();
      record(`фикстура получена из Rust, ${fixture.cases.length} случаев`);
    } catch (error) {
      fixtureError = describe(error);
    }
  });

  onDestroy(() => {
    destroyed = true;
    if (auxclickTimer !== null) {
      clearTimeout(auxclickTimer);
      auxclickTimer = null;
    }
    frameApi = null;
  });

  const checks = $derived<Check[]>([
    {
      name: "Родитель видит contentDocument кадра",
      ok: hasDocument,
      detail:
        hasDocument === null
          ? "кадр ещё не загружен"
          : hasDocument
            ? "document доступен (кадр владеет им — MessageFrame)"
            : "document недоступен: перехват возможен только через backstop",
    },
    {
      name: "Адрес кадра остался about:srcdoc",
      ok: hrefIsOpaque(frameHref) ? null : frameHref === "about:srcdoc",
      detail: frameHref,
    },
    {
      name: "Inline-скрипт письма не выполнился",
      ok: scriptRan === null ? null : scriptRan === false,
      detail:
        scriptRan === null
          ? "нет доступа к window кадра"
          : scriptRan
            ? "скрипт выполнился — защита не работает"
            : "window.__spikeScriptRan не выставлен",
    },
    {
      name: "onclick из разметки не выполнился",
      ok: onclickRan === null ? null : onclickRan === false,
      detail:
        onclickRan === null
          ? "нет доступа к window кадра"
          : onclickRan
            ? "обработчик из письма выполнился"
            : "window.__spikeOnclickRan не выставлен",
    },
    {
      // Три независимых сигнала: registry (inspect().handlers === 5 на текущем
      // contentDocument), attach-отчёт актуального поколения, checkHandlers().
      name: "Слушатели перехвата навешаны (registry + attach + функционально)",
      ok:
        handlerCount === 5 &&
        attachGeneration !== null &&
        attachGeneration === docGeneration &&
        handlerCheck !== null &&
        handlerCheckGeneration === docGeneration
          ? handlerCheck.click &&
            handlerCheck.auxclick &&
            handlerCheck.contextmenu &&
            handlerCheck.submit &&
            !handlerCheck.navigated
          : null,
      detail:
        `registry=${handlerCount}/5, attach=${attachGeneration === null ? "нет" : attachGeneration}` +
        `/${docGeneration}, функционально=${handlerCheck ? "выполнено" : "не выполнено"}`,
    },
    {
      name: "Sandbox без scripts, popups и forms",
      ok: sandboxAttr === "" ? null : sandboxIsMinimal(sandboxAttr),
      detail: sandboxAttr,
    },
    {
      name: "Клик или Enter по ссылке дошёл до диалога",
      ok: counters.opened + counters.cancelled > 0 ? true : null,
      detail: `открыто ${counters.opened}, отменено ${counters.cancelled}`,
    },
    {
      name: "Средняя кнопка перехвачена, переход не начался",
      ok:
        counters.auxclick === 0
          ? null
          : auxclickBackstopRun !== null || auxclickNavigation === true
            ? false
            : auxclickNavigation === null
              ? null
              : !auxclickNavigation,
      detail:
        counters.auxclick === 0
          ? "нажатий ещё не было"
          : `auxclick: ${counters.auxclick}, href=${auxclickHref}, пересозданий: ${recreations}`,
    },
    {
      name: "javascript: и file: отклонены в Rust",
      ok: counters.rejected > 0 ? true : null,
      detail: `отклонено адресов: ${counters.rejected}`,
    },
  ]);

  /** Кадру оставлено ровно одно право: быть того же происхождения, что родитель. */
  function sandboxIsMinimal(value: string): boolean {
    return (
      value.includes("allow-same-origin") &&
      !value.includes("allow-scripts") &&
      !value.includes("allow-popups") &&
      !value.includes("allow-forms") &&
      !value.includes("allow-top-navigation")
    );
  }
</script>

<section class="spike">
  <header class="spike-head">
    <div>
      <h2>{t("spike.title")}</h2>
      <p>{t("spike.description")}</p>
    </div>
    <button class="close" onclick={onclose}>{t("spike.close")}</button>
  </header>

  {#if fixtureError}
    <p class="error">{t("spike.fixtureError", { error: fixtureError })}</p>
  {:else if fixture === null}
    <p class="muted">{t("spike.loading")}</p>
  {:else}
    <div class="spike-grid">
      <div class="frame-pane">
        <div class="frame-bar">
          <span class="muted">sandbox="{sandboxAttr}"</span>
          <span class="muted">frame: {frameHref}</span>
        </div>
        <MessageFrame
          html={fixture.html}
          title={t("spike.fixtureTitle")}
          bind:api={frameApi}
          onreport={handleReport}
        />
        <div class="frame-actions">
          <button onclick={inspectNow}>{t("spike.inspect")}</button>
          <button onclick={checkHandlersNow}>{t("spike.checkHandlers")}</button>
          <button onclick={reload}>{t("spike.recreate")}</button>
          <button onclick={resetFrame}>{t("spike.resetCounters")}</button>
        </div>
      </div>

      <aside class="side">
        <h3>{t("spike.criteria")}</h3>
        <ul class="checks">
          {#each checks as check}
            <li class={check.ok === null ? "skip" : check.ok ? "pass" : "fail"}>
              <span class="mark" aria-hidden="true">
                {check.ok === null ? "?" : check.ok ? "✓" : "✗"}
              </span>
              <span>
                <strong>{check.name}</strong>
                <span class="detail">{check.detail}</span>
              </span>
            </li>
          {/each}
        </ul>

        <h3>{t("spike.counters")}</h3>
        <dl class="counters">
          <div><dt>click</dt><dd>{counters.click}</dd></div>
          <div><dt>auxclick</dt><dd>{counters.auxclick}</dd></div>
          <div><dt>contextmenu</dt><dd>{counters.contextmenu}</dd></div>
          <div><dt>submit</dt><dd>{counters.submit}</dd></div>
          <div><dt>{t("spike.opened")}</dt><dd>{counters.opened}</dd></div>
          <div><dt>{t("spike.cancelled")}</dt><dd>{counters.cancelled}</dd></div>
          <div><dt>{t("spike.rejected")}</dt><dd>{counters.rejected}</dd></div>
        </dl>

        <h3>{t("spike.log")}</h3>
        <ol class="log">
          {#each log as entry (entry.id)}
            <li>{entry.text}</li>
          {/each}
        </ol>
      </aside>
    </div>
  {/if}
</section>

<style>
  .spike {
    grid-column: 1 / -1;
    grid-row: 2 / 3;
    display: flex;
    flex-direction: column;
    gap: 14px;
    min-height: 0;
    padding: 18px 20px;
    background: var(--bg);
    overflow: auto;
  }

  .spike-head {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: 16px;
  }

  h2 {
    margin: 0 0 4px;
    font-size: 16px;
    letter-spacing: -0.01em;
  }

  .spike-head p {
    margin: 0;
    max-width: 72ch;
    color: var(--text-muted);
    font-size: 13px;
  }

  .close,
  .frame-actions button {
    padding: 7px 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--bg-elevated);
    font-size: 13px;
  }

  .close:hover,
  .frame-actions button:hover {
    background: var(--bg-hover);
  }

  .spike-grid {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 320px;
    gap: 16px;
    flex: 1;
    min-height: 0;
  }

  .frame-pane {
    display: flex;
    flex-direction: column;
    min-height: 0;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--bg-panel);
    overflow: hidden;
  }

  .frame-bar {
    display: flex;
    justify-content: space-between;
    gap: 12px;
    padding: 7px 12px;
    border-bottom: 1px solid var(--border);
    font-size: 12px;
    font-variant-numeric: tabular-nums;
  }

  .frame-actions {
    display: flex;
    gap: 8px;
    padding: 10px 12px;
    border-top: 1px solid var(--border);
  }

  .side {
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-height: 0;
    overflow: auto;
  }

  h3 {
    margin: 8px 0 0;
    color: var(--text-muted);
    font-size: 12px;
    font-weight: 600;
    letter-spacing: 0.04em;
    text-transform: uppercase;
  }

  .checks,
  .log {
    margin: 0;
    padding: 0;
    list-style: none;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .checks li {
    display: flex;
    gap: 8px;
    padding: 7px 9px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--bg-panel);
    font-size: 12.5px;
  }

  .checks li strong {
    display: block;
    font-weight: 600;
  }

  .detail {
    color: var(--text-muted);
  }

  .mark {
    flex: 0 0 14px;
    font-weight: 700;
  }

  .pass .mark {
    color: #58c98a;
  }

  .fail .mark {
    color: var(--danger);
  }

  .skip .mark {
    color: var(--text-dim);
  }

  .counters {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 6px;
    margin: 0;
    font-size: 12.5px;
  }

  .counters div {
    display: flex;
    justify-content: space-between;
    padding: 5px 9px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--bg-panel);
  }

  .counters dd {
    margin: 0;
    font-variant-numeric: tabular-nums;
  }

  .log li {
    padding: 6px 9px;
    border-left: 2px solid var(--border);
    color: var(--text-muted);
    font-size: 12px;
    font-variant-numeric: tabular-nums;
  }

  .muted {
    color: var(--text-muted);
  }

  .error {
    color: var(--danger);
  }

  @media (max-width: 900px) {
    .spike-grid {
      grid-template-columns: minmax(0, 1fr);
    }
  }
</style>
