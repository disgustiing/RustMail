<script lang="ts">
  import {
    escapeHtml,
    htmlDiffersFromText,
    htmlHasContent,
    htmlToPlainText,
    isSafeUrl,
    previewDocumentHtml,
    textToHtmlParagraphs,
    type ComposeBodyFormat,
  } from "../compose";
  import { t } from "../i18n";
  import {
    COMMAND_FOR_FORMAT,
    collectTagChains,
    emptyFormatStates,
    mergeFormatStates,
    sameCaret,
    summarizeFormats,
    toggleFormatIntent,
    type CaretPosition,
    type EditorFormat,
    type FormatIntent,
    type FormatStates,
  } from "../richEditor";

  let {
    text = $bindable(""),
    html = $bindable(""),
    format = $bindable<ComposeBodyFormat>("text/plain"),
    subject = "",
    disabled = false,
  }: {
    /** Plain text-представление; хранится отдельно от HTML. */
    text?: string;
    /** HTML-представление rich-режима. */
    html?: string;
    format?: ComposeBodyFormat;
    subject?: string;
    disabled?: boolean;
  } = $props();

  let richEl = $state<HTMLDivElement | null>(null);
  let linkInput = $state<HTMLInputElement | null>(null);
  let linkOpen = $state(false);
  let linkUrl = $state("");
  let linkError = $state<string | null>(null);
  let linkSavedRange = $state<Range | null>(null);
  let switchWarning = $state<string | null>(null);
  let pendingFormat = $state<ComposeBodyFormat | null>(null);
  let previewOpen = $state(false);
  let previewDoc = $state("");
  let formatStates = $state<FormatStates>(emptyFormatStates());
  /** Независимое намерение по каждому формату для следующего ввода. */
  let pendingIntent = $state<FormatIntent>({});
  /** Позиция курсора, для которой действует `pendingIntent`. */
  let pendingCaret: CaretPosition | null = null;

  /** Последняя синхронизация rich DOM, чтобы не сбрасывать курсор. */
  let lastLoadedHtml: string | null = null;

  function syncRichToModel() {
    if (!richEl) return;
    const next = richEl.innerHTML;
    if (next !== html) html = next;
    lastLoadedHtml = html;
  }

  // При входе в rich-режим загружаем HTML один раз; дальнейшие правки живут в DOM.
  $effect(() => {
    if (format === "text/html" && richEl && lastLoadedHtml !== html) {
      richEl.innerHTML = html;
      lastLoadedHtml = html;
    }
  });

  function loadHtmlIntoEditor(nextHtml: string) {
    html = nextHtml;
    lastLoadedHtml = nextHtml;
    if (richEl) richEl.innerHTML = nextHtml;
  }

  function requestFormat(next: ComposeBodyFormat) {
    if (next === format) return;
    if (next === "text/html") {
      // Plain → rich: не теряем HTML, если он уже был.
      const hasHtml = htmlHasContent(html);
      if (!hasHtml) loadHtmlIntoEditor(textToHtmlParagraphs(text));
      format = "text/html";
      lastLoadedHtml = html;
      switchWarning = null;
      pendingFormat = null;
      resetIntent();
      queueMicrotask(() => {
        richEl?.focus();
        updateFormatStates();
      });
      return;
    }
    // Rich → plain: если HTML содержит форматирование, спрашиваем подтверждение.
    if (htmlHasContent(html) && htmlDiffersFromText(html, text)) {
      pendingFormat = "text/plain";
      switchWarning = t("compose.switchToPlainWarning");
      return;
    }
    if (!text.trim() && htmlHasContent(html)) text = htmlToPlainText(html);
    format = "text/plain";
    formatStates = emptyFormatStates();
    resetIntent();
    switchWarning = null;
    pendingFormat = null;
  }

  function confirmSwitch() {
    if (pendingFormat === "text/plain") {
      text = htmlToPlainText(html);
      format = "text/plain";
      formatStates = emptyFormatStates();
      resetIntent();
    }
    switchWarning = null;
    pendingFormat = null;
  }

  function cancelSwitch() {
    switchWarning = null;
    pendingFormat = null;
    richEl?.focus();
  }

  /* ---------- Выделение: сохраняем перед нажатием кнопок панели ---------- */

  let savedRange: Range | null = null;

  function selectionInsideEditor(): Range | null {
    const selection = window.getSelection();
    if (!selection || selection.rangeCount === 0 || !richEl) return null;
    if (!richEl.contains(selection.anchorNode)) return null;
    return selection.getRangeAt(0);
  }

  function saveSelection() {
    const range = selectionInsideEditor();
    savedRange = range ? range.cloneRange() : null;
  }

  function restoreSelection() {
    if (savedRange && richEl) {
      const selection = window.getSelection();
      selection?.removeAllRanges();
      selection?.addRange(savedRange);
    }
    richEl?.focus();
  }

  function caretAt(range: Range | null): CaretPosition | null {
    if (!range || !range.collapsed) return null;
    return { node: range.startContainer, offset: range.startOffset };
  }

  function resetIntent() {
    pendingIntent = {};
    pendingCaret = null;
  }

  function exec(command: string, value?: string) {
    if (disabled) return;
    // Кнопки панели не забирают фокус (onmousedown preventDefault), но если
    // фокус всё же ушёл — восстанавливаем сохранённое выделение.
    if (document.activeElement !== richEl) restoreSelection();
    resetIntent();
    document.execCommand("styleWithCSS", false, "false");
    document.execCommand(command, false, value);
    syncRichToModel();
    updateFormatStates();
  }

  function formatBlock(tag: "p" | "h1" | "h2" | "h3") {
    if (format !== "text/html") return;
    exec("formatBlock", tag);
  }

  /**
   * Переключение модификатора. При схлопнутом курсоре каждый формат хранит
   * собственное намерение в `pendingIntent`, независимо от остальных: браузер
   * после следующей команды перестаёт сообщать состояние предыдущей через
   * queryCommandState, поэтому опираться на него для панели нельзя.
   */
  function toggleFormat(editorFormat: EditorFormat) {
    if (disabled || format !== "text/html" || !richEl) return;
    const el = richEl;
    if (document.activeElement !== el) restoreSelection();
    const range = selectionInsideEditor();
    if (!range) return;
    const caret = caretAt(range);
    if (caret) {
      const domStates = summarizeFormats(collectTagChains(range, el));
      if (pendingCaret && !sameCaret(pendingCaret, caret)) resetIntent();
      pendingIntent = toggleFormatIntent(pendingIntent, domStates, editorFormat);
    } else {
      resetIntent();
    }
    document.execCommand("styleWithCSS", false, "false");
    document.execCommand(COMMAND_FOR_FORMAT[editorFormat], false);
    syncRichToModel();
    if (caret) {
      const after = caretAt(selectionInsideEditor());
      if (after) pendingCaret = after;
      else resetIntent();
    }
    updateFormatStates();
  }

  /* ---------- Активное состояние кнопок ---------- */

  /**
   * Визуальное состояние = фактический DOM в текущей позиции + независимое
   * намерение следующего ввода (только при схлопнутом курсоре). При движении
   * курсора в другую позицию намерение сбрасывается, и состояние берётся из DOM.
   */
  function updateFormatStates() {
    if (disabled || format !== "text/html" || !richEl) return;
    const el = richEl;
    const range = selectionInsideEditor();
    if (!range) return;
    const caret = caretAt(range);
    const domStates = summarizeFormats(collectTagChains(range, el));
    if (!caret) {
      resetIntent();
      formatStates = mergeFormatStates(domStates, pendingIntent, false);
      return;
    }
    if (pendingCaret && !sameCaret(pendingCaret, caret)) resetIntent();
    formatStates = mergeFormatStates(domStates, pendingIntent, true);
  }

  // Состояние обновляется при выделении, вводе, перемещении курсора
  // (selectionchange) и при возврате фокуса в редактор.
  $effect(() => {
    if (format !== "text/html") return;
    const onSelectionChange = () => updateFormatStates();
    document.addEventListener("selectionchange", onSelectionChange);
    return () => document.removeEventListener("selectionchange", onSelectionChange);
  });

  /* ---------- Ссылка ---------- */

  function insertLink() {
    const raw = linkUrl.trim();
    if (!isSafeUrl(raw)) {
      linkError = t("compose.linkInvalid");
      linkInput?.focus();
      return;
    }
    linkError = null;
    linkOpen = false;
    linkUrl = "";
    if (linkSavedRange && richEl) {
      const selection = window.getSelection();
      selection?.removeAllRanges();
      selection?.addRange(linkSavedRange);
      richEl.focus();
    } else {
      richEl?.focus();
    }
    const selected = window.getSelection()?.toString() ?? "";
    if (selected.trim()) {
      document.execCommand("styleWithCSS", false, "false");
      document.execCommand("createLink", false, raw);
      const anchor = window.getSelection()?.anchorNode?.parentElement?.closest("a");
      if (anchor) anchor.setAttribute("href", raw);
    } else {
      const safe = escapeHtml(raw);
      document.execCommand("insertHTML", false, `<a href="${safe}">${safe}</a>`);
    }
    resetIntent();
    syncRichToModel();
    updateFormatStates();
    linkSavedRange = null;
  }

  function openLinkDialog() {
    if (disabled) return;
    saveSelection();
    linkSavedRange = savedRange;
    linkUrl = "";
    linkError = null;
    linkOpen = true;
    queueMicrotask(() => linkInput?.focus());
  }

  function cancelLink() {
    linkOpen = false;
    linkError = null;
    linkUrl = "";
    richEl?.focus();
  }

  function onLinkKeydown(event: KeyboardEvent) {
    if (event.key === "Enter") {
      event.preventDefault();
      insertLink();
    } else if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      cancelLink();
    }
  }

  function onRichInput() {
    // После ввода DOM уже содержит фактическое форматирование — намерение
    // сбрасываем и синхронизируем панель с реальными тегами у курсора.
    resetIntent();
    syncRichToModel();
    updateFormatStates();
    if (linkError && linkOpen) linkError = null;
  }

  function onRichFocus() {
    document.execCommand("defaultParagraphSeparator", false, "p");
    updateFormatStates();
  }

  function onRichPaste(event: ClipboardEvent) {
    // Вставка как обычный текст: не тащим в письмо чужой HTML и скрипты.
    const textData = event.clipboardData?.getData("text/plain");
    if (textData === undefined) return;
    event.preventDefault();
    document.execCommand("insertText", false, textData);
    resetIntent();
    syncRichToModel();
    updateFormatStates();
  }

  /* ---------- Предпросмотр: отдельный режим с живым обновлением ---------- */

  function togglePreview() {
    if (format === "text/html") syncRichToModel();
    previewOpen = !previewOpen;
    if (previewOpen) saveSelection();
  }

  // Документ предпросмотра пересобирается с задержкой при каждом изменении
  // содержимого — предпросмотр всегда показывает актуальное письмо.
  $effect(() => {
    if (!previewOpen) {
      previewDoc = "";
      return;
    }
    const body =
      format === "text/html"
        ? { format: "text/html" as const, content: html }
        : { format: "text/plain" as const, content: text };
    const timer = window.setTimeout(() => {
      previewDoc = previewDocumentHtml(body, subject);
    }, 300);
    return () => window.clearTimeout(timer);
  });
</script>

<div class="editor">
  {#if linkOpen}
    <div class="link-bar" role="group" aria-label={t("compose.linkAria")}>
      <label class="link-label" for="compose-link-url">{t("compose.linkUrl")}</label>
      <input
        id="compose-link-url"
        class="link-input"
        type="url"
        inputmode="url"
        autocomplete="off"
        spellcheck="false"
        placeholder="https://example.com"
        bind:value={linkUrl}
        bind:this={linkInput}
        aria-invalid={Boolean(linkError)}
        aria-describedby="compose-link-error"
        onkeydown={onLinkKeydown}
        oninput={() => (linkError = null)}
      />
      <button type="button" class="tool-btn" onclick={insertLink}>
        {t("compose.linkApply")}
      </button>
      <button type="button" class="tool-btn" onclick={cancelLink}>
        {t("compose.linkCancel")}
      </button>
      {#if linkError}
        <p id="compose-link-error" class="link-error" role="alert">{linkError}</p>
      {:else}
        <p id="compose-link-error" class="link-hint">{t("compose.linkHint")}</p>
      {/if}
    </div>
  {/if}

  {#if switchWarning}
    <div class="switch-warn" role="alertdialog" aria-label={t("compose.switchWarningAria")}>
      <p class="warn-text">{switchWarning}</p>
      <div class="warn-actions">
        <button type="button" class="tool-btn" onclick={cancelSwitch}>
          {t("compose.switchCancel")}
        </button>
        <button type="button" class="tool-btn primary" onclick={confirmSwitch}>
          {t("compose.switchConfirm")}
        </button>
      </div>
    </div>
  {/if}

  <div class="surface" class:with-preview={previewOpen}>
    {#if format === "text/plain"}
      <textarea
        id="compose-body"
        class="body-input"
        rows="10"
        disabled={disabled}
        placeholder={t("compose.bodyPlaceholder")}
        bind:value={text}
      ></textarea>
    {:else}
      <div
        id="compose-body"
        class="rich"
        role="textbox"
        aria-multiline="true"
        aria-label={t("compose.body")}
        contenteditable={disabled ? "false" : "true"}
        tabindex="0"
        spellcheck="true"
        bind:this={richEl}
        oninput={onRichInput}
        onpaste={onRichPaste}
        onfocus={onRichFocus}
        onkeyup={updateFormatStates}
        onmouseup={updateFormatStates}
        onblur={syncRichToModel}
      ></div>
    {/if}

    {#if previewOpen}
      <div class="preview" role="region" aria-label={t("compose.previewRegion")}>
        <p class="preview-title">{t("compose.previewRegion")}</p>
        {#if previewDoc}
          <iframe
            class="preview-frame"
            title={t("compose.previewRegion")}
            sandbox="allow-same-origin"
            referrerpolicy="no-referrer"
            srcdoc={previewDoc}
          ></iframe>
        {:else}
          <p class="preview-empty">{t("compose.previewEmpty")}</p>
        {/if}
      </div>
    {/if}
  </div>

  <div class="toolbar" role="toolbar" aria-label={t("compose.toolbarAria")}>
    <div class="group" role="group" aria-label={t("compose.modeAria")}>
      <button
        type="button"
        class="tool wide"
        class:active={format === "text/plain"}
        aria-pressed={format === "text/plain"}
        disabled={disabled}
        onclick={() => requestFormat("text/plain")}
        title={t("compose.modePlain")}
      >
        {t("compose.modePlainShort")}
      </button>
      <button
        type="button"
        class="tool wide"
        class:active={format === "text/html"}
        aria-pressed={format === "text/html"}
        disabled={disabled}
        onclick={() => requestFormat("text/html")}
        title={t("compose.modeHtml")}
      >
        {t("compose.modeHtmlShort")}
      </button>
    </div>

    {#if format === "text/html"}
      <span class="sep" aria-hidden="true"></span>

      <div class="group" role="group" aria-label={t("compose.formatGroupBlocks")}>
        <button type="button" class="tool wide" disabled={disabled}
          onmousedown={(event) => event.preventDefault()}
          onclick={() => formatBlock("p")}>{t("compose.paragraph")}</button>
        <button type="button" class="tool" disabled={disabled} aria-label={t("compose.heading1")}
          onmousedown={(event) => event.preventDefault()}
          onclick={() => formatBlock("h1")}>H1</button>
        <button type="button" class="tool" disabled={disabled} aria-label={t("compose.heading2")}
          onmousedown={(event) => event.preventDefault()}
          onclick={() => formatBlock("h2")}>H2</button>
        <button type="button" class="tool" disabled={disabled} aria-label={t("compose.heading3")}
          onmousedown={(event) => event.preventDefault()}
          onclick={() => formatBlock("h3")}>H3</button>
      </div>

      <span class="sep" aria-hidden="true"></span>

      <div class="group" role="group" aria-label={t("compose.formatGroupText")}>
        <button
          type="button"
          class="tool"
          aria-label={t("compose.bold")}
          title={t("compose.bold")}
          aria-pressed={formatStates.bold === "on"}
          data-mixed={formatStates.bold === "mixed"}
          disabled={disabled}
          onmousedown={(event) => event.preventDefault()}
          onclick={() => toggleFormat("bold")}
        >
          <svg viewBox="0 0 24 24" aria-hidden="true">
            <path d="M7 5h5.5a3.5 3.5 0 0 1 0 7H7zM7 12h6.5a3.5 3.5 0 0 1 0 7H7z" />
          </svg>
        </button>
        <button
          type="button"
          class="tool"
          aria-label={t("compose.italic")}
          title={t("compose.italic")}
          aria-pressed={formatStates.italic === "on"}
          data-mixed={formatStates.italic === "mixed"}
          disabled={disabled}
          onmousedown={(event) => event.preventDefault()}
          onclick={() => toggleFormat("italic")}
        >
          <svg viewBox="0 0 24 24" aria-hidden="true">
            <path d="M15 5h-5M14 19H9M13.5 5l-3 14" />
          </svg>
        </button>
        <button
          type="button"
          class="tool"
          aria-label={t("compose.underline")}
          title={t("compose.underline")}
          aria-pressed={formatStates.underline === "on"}
          data-mixed={formatStates.underline === "mixed"}
          disabled={disabled}
          onmousedown={(event) => event.preventDefault()}
          onclick={() => toggleFormat("underline")}
        >
          <svg viewBox="0 0 24 24" aria-hidden="true">
            <path d="M7 4v7a5 5 0 0 0 10 0V4M5 20h14" />
          </svg>
        </button>
        <button
          type="button"
          class="tool"
          aria-label={t("compose.strike")}
          title={t("compose.strike")}
          aria-pressed={formatStates.strikeThrough === "on"}
          data-mixed={formatStates.strikeThrough === "mixed"}
          disabled={disabled}
          onmousedown={(event) => event.preventDefault()}
          onclick={() => toggleFormat("strikeThrough")}
        >
          <svg viewBox="0 0 24 24" aria-hidden="true">
            <path
              d="M4 12h16M16 7c-.7-1.7-2.7-3-5-3-2.4 0-4 1.4-4 3 0 .9.4 1.7 1.3 2.3M8 16.5c.8 1.9 2.9 3.5 5.3 3.5 2.3 0 3.7-1.3 3.7-3 0-.9-.4-1.7-1.2-2.3"
            />
          </svg>
        </button>
      </div>

      <span class="sep" aria-hidden="true"></span>

      <div class="group" role="group" aria-label={t("compose.formatGroupList")}>
        <button
          type="button"
          class="tool"
          aria-label={t("compose.bulletList")}
          title={t("compose.bulletList")}
          aria-pressed={formatStates.bulletList === "on"}
          data-mixed={formatStates.bulletList === "mixed"}
          disabled={disabled}
          onmousedown={(event) => event.preventDefault()}
          onclick={() => toggleFormat("bulletList")}
        >
          <svg viewBox="0 0 24 24" aria-hidden="true">
            <path d="M9 6h11M9 12h11M9 18h11M4.5 6h.01M4.5 12h.01M4.5 18h.01" />
          </svg>
        </button>
        <button
          type="button"
          class="tool"
          aria-label={t("compose.numberedList")}
          title={t("compose.numberedList")}
          aria-pressed={formatStates.numberedList === "on"}
          data-mixed={formatStates.numberedList === "mixed"}
          disabled={disabled}
          onmousedown={(event) => event.preventDefault()}
          onclick={() => toggleFormat("numberedList")}
        >
          <svg viewBox="0 0 24 24" aria-hidden="true">
            <path d="M10 6h10M10 12h10M10 18h10" />
            <text x="3" y="8" class="digit">1</text>
            <text x="3" y="14.5" class="digit">2</text>
            <text x="3" y="21" class="digit">3</text>
          </svg>
        </button>
      </div>

      <span class="sep" aria-hidden="true"></span>

      <div class="group" role="group" aria-label={t("compose.formatGroupActions")}>
        <button
          type="button"
          class="tool"
          aria-label={t("compose.undo")}
          title={t("compose.undo")}
          disabled={disabled}
          onmousedown={(event) => event.preventDefault()}
          onclick={() => exec("undo")}
        >
          <svg viewBox="0 0 24 24" aria-hidden="true">
            <path d="M9 14l-5-5 5-5M4 9h10a5.5 5.5 0 0 1 0 11h-3" />
          </svg>
        </button>
        <button
          type="button"
          class="tool"
          aria-label={t("compose.redo")}
          title={t("compose.redo")}
          disabled={disabled}
          onmousedown={(event) => event.preventDefault()}
          onclick={() => exec("redo")}
        >
          <svg viewBox="0 0 24 24" aria-hidden="true">
            <path d="M15 14l5-5-5-5M20 9H10a5.5 5.5 0 0 0 0 11h3" />
          </svg>
        </button>
        <button
          type="button"
          class="tool"
          aria-label={t("compose.link")}
          title={t("compose.link")}
          disabled={disabled}
          onmousedown={(event) => event.preventDefault()}
          onclick={openLinkDialog}
        >
          <svg viewBox="0 0 24 24" aria-hidden="true">
            <path
              d="M10.5 13.5a4 4 0 0 0 5.7 0l2.8-2.8a4 4 0 1 0-5.7-5.7l-1.4 1.4M13.5 10.5a4 4 0 0 0-5.7 0l-2.8 2.8a4 4 0 1 0 5.7 5.7l1.4-1.4"
            />
          </svg>
        </button>
        <button
          type="button"
          class="tool"
          aria-label={t("compose.clearFormatting")}
          title={t("compose.clearFormatting")}
          disabled={disabled}
          onmousedown={(event) => event.preventDefault()}
          onclick={() => exec("removeFormat")}
        >
          <svg viewBox="0 0 24 24" aria-hidden="true">
            <path d="M5 6V4h9v2M9.5 4v13M7.5 17h4M16 11l5 5M21 11l-5 5" />
          </svg>
        </button>
      </div>
    {/if}

    <span class="spacer" aria-hidden="true"></span>

    <button
      type="button"
      class="tool wide"
      class:active={previewOpen}
      aria-pressed={previewOpen}
      aria-label={t("compose.previewAria")}
      title={previewOpen ? t("compose.hidePreview") : t("compose.preview")}
      disabled={disabled}
      onclick={togglePreview}
    >
      {previewOpen ? t("compose.hidePreview") : t("compose.preview")}
    </button>
  </div>
</div>

<style>
  .editor {
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-width: 0;
  }

  .surface {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    align-items: stretch;
    gap: 8px;
    min-width: 0;
  }

  .body-input,
  .rich,
  .preview-frame {
    width: 100%;
    min-width: 0;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--bg-elevated);
    color: var(--text);
    font: inherit;
    font-size: 13.5px;
  }

  .body-input {
    min-height: 300px;
    padding: 10px 12px;
    resize: vertical;
    line-height: 1.5;
  }

  .rich {
    min-height: 300px;
    max-height: 52vh;
    overflow-y: auto;
    padding: 10px 12px;
    line-height: 1.5;
    outline: none;
    overflow-wrap: anywhere;
  }

  .rich:focus-visible,
  .body-input:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 1px;
  }

  .rich :global(a) {
    color: var(--accent);
  }

  .rich :global(ul),
  .rich :global(ol) {
    margin: 4px 0;
    padding-left: 20px;
  }

  .rich :global(p) {
    margin: 0 0 0.6em;
  }

  .rich :global(h1),
  .rich :global(h2),
  .rich :global(h3) {
    margin: 0.55em 0 0.3em;
    line-height: 1.25;
  }

  .rich :global(blockquote) {
    margin: 4px 0;
    padding-left: 10px;
    border-left: 2px solid var(--border);
  }

  .body-input::placeholder {
    color: var(--text-dim);
  }

  .preview {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
  }

  .preview-title {
    margin: 0;
    color: var(--text-dim);
    font-size: 11.5px;
  }

  .preview-frame {
    flex: 1;
    min-height: 240px;
    max-height: 40vh;
    background: #ffffff;
  }

  .preview-empty {
    margin: 0;
    padding: 10px;
    border: 1px dashed var(--border);
    border-radius: var(--radius);
    color: var(--text-dim);
    font-size: 12px;
  }

  /* ---------- Панель инструментов ---------- */

  .toolbar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    padding: 6px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--bg-elevated);
  }

  .group {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 2px;
    min-width: 0;
  }

  .sep {
    width: 1px;
    height: 22px;
    flex: none;
    background: var(--border);
  }

  .spacer {
    flex: 1 1 8px;
  }

  .tool {
    display: inline-grid;
    place-items: center;
    min-width: 36px;
    min-height: 34px;
    padding: 0 9px;
    border: 1px solid transparent;
    border-radius: 6px;
    color: var(--text-muted);
    font-size: 13px;
  }

  .tool svg {
    width: 17px;
    height: 17px;
    fill: none;
    stroke: currentColor;
    stroke-width: 1.8;
    stroke-linecap: round;
    stroke-linejoin: round;
  }

  .tool :global(.digit) {
    fill: currentColor;
    stroke: none;
    font-size: 7.5px;
    font-family: var(--font);
  }

  .tool:hover:not(:disabled) {
    background: var(--bg-hover);
    color: var(--text);
  }

  .tool:active:not(:disabled) {
    background: var(--bg-active);
  }

  .tool.active,
  .tool[aria-pressed="true"] {
    background: var(--accent-soft);
    border-color: var(--accent);
    color: var(--accent);
  }

  .tool[data-mixed="true"] {
    color: var(--accent);
    border-style: dashed;
    border-color: color-mix(in srgb, var(--accent) 55%, transparent);
  }

  .tool.wide {
    padding: 0 12px;
    font-size: 12.5px;
  }

  .tool:disabled {
    opacity: 0.55;
    cursor: default;
  }

  /* ---------- Диалог ссылки и предупреждение ---------- */

  .link-bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    padding: 6px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--bg-elevated);
  }

  .link-label {
    font-size: 12px;
    color: var(--text-muted);
  }

  .link-input {
    flex: 1 1 180px;
    min-width: 0;
    min-height: 30px;
    padding: 4px 8px;
    border: 1px solid var(--border);
    border-radius: 5px;
    background: var(--bg-panel);
    color: var(--text);
    font: inherit;
    font-size: 12.5px;
  }

  .link-input:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 1px;
  }

  .link-input[aria-invalid="true"] {
    border-color: var(--danger);
  }

  .tool-btn {
    min-height: 32px;
    padding: 4px 12px;
    border: 1px solid var(--border);
    border-radius: 5px;
    background: var(--bg-panel);
    color: var(--text);
    font-size: 12px;
  }

  .tool-btn:hover {
    background: var(--bg-hover);
  }

  .tool-btn.primary {
    border-color: var(--accent);
    background: var(--accent);
    color: #0b0e14;
    font-weight: 600;
  }

  .link-error,
  .link-hint {
    flex: 1 1 100%;
    margin: 0;
    font-size: 11.5px;
    overflow-wrap: anywhere;
  }

  .link-error {
    color: var(--danger);
  }

  .link-hint {
    color: var(--text-dim);
  }

  .switch-warn {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--accent-soft);
  }

  .warn-text {
    margin: 0;
    font-size: 12px;
    overflow-wrap: anywhere;
  }

  .warn-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }

  @media (max-width: 620px) {
    .toolbar {
      gap: 4px;
      padding: 5px 6px;
    }

    .tool {
      min-width: 34px;
      min-height: 32px;
    }
  }

  @media (prefers-reduced-motion: reduce) {
    .tool {
      transition: none;
    }
  }
</style>
