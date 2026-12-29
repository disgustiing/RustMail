<script lang="ts">
  import { onDestroy, untrack } from "svelte";

  import MessageFrame from "./MessageFrame.svelte";
  import { initialUnsubscribeAction, shouldAutoLoadImages } from "../privacySettings";
  import {
    beginOneClick,
    beginUnsubscribeOperation,
    closeUnsubscribeMenu,
    finishUnsubscribeOperation,
    initialUnsubscribeState,
    openUnsubscribeMenu,
    resetUnsubscribeState,
    type UnsubscribeOutcome,
  } from "../unsubscribeState";
  import {
    blockSender,
    getMessageBody,
    loadRemoteImages,
    newsletterOneClick,
    newsletterOpenMailto,
    openLink,
    saveAttachment,
    splitTextLinks,
    unblockSender,
  } from "../api";
  import { t } from "../i18n";
  import { formatAddress, formatBytes, formatFullDate } from "../format";
  import type { MessageBodyView, TextSegment } from "../types";

  /**
   * Идентификатор выбранного письма. Тело запрашивается здесь, через
   * `message_body`; снимок ящика полные тела не содержит.
   */
  let {
    messageId,
    onopened,
    onarchive,
    archiveAvailable = false,
    archiveHint = null,
    archiveBusy = false,
    onunarchive,
    unarchiveAvailable = false,
    unarchiveHint = null,
    unarchiveBusy = false,
    ondelete,
    deleteAvailable = false,
    deleteHint = null,
    deleteBusy = false,
    onunread,
    unreadAvailable = false,
    unreadBusy = false,
    onspam,
    spamAvailable = false,
    spamBusy = false,
    onrestore,
    restoreAvailable = false,
    restoreBusy = false,
    onreply,
    onbrowse,
    accountId = null,
    oneClickConfirm = true,
    autoLoadImages = false,
  }: {
    /** Подтверждать перед каждым One-Click POST (RFC 8058). */
    oneClickConfirm?: boolean;
    /** Загружать внешние изображения сразу при открытии письма. */
    autoLoadImages?: boolean;
    /** Показать все письма рассылки (по List-ID) или отправителя (fallback). */
    onbrowse?: (mode: "list" | "sender", key: string, label: string) => void;
    accountId?: string | null;
    /** Открыть ответ/ответ всем/пересылку по загруженному письму. */
    onreply?: (mode: "reply" | "reply_all" | "forward", body: MessageBodyView) => void;
    onreplyBusy?: boolean;
    messageId: number | null;
    /** Вызывается один раз после успешной загрузки тела письма. */
    onopened?: (messageId: number) => void;
    onarchive?: () => void;
    archiveAvailable?: boolean;
    archiveHint?: string | null;
    archiveBusy?: boolean;
    /** Переместить открытое письмо из архива во «Входящие». */
    onunarchive?: () => void;
    unarchiveAvailable?: boolean;
    unarchiveHint?: string | null;
    unarchiveBusy?: boolean;
    /** Переместить открытое письмо в корзину. */
    ondelete?: () => void;
    deleteAvailable?: boolean;
    deleteHint?: string | null;
    deleteBusy?: boolean;
    onunread?: () => void;
    unreadAvailable?: boolean;
    unreadBusy?: boolean;
    onspam?: () => void;
    spamAvailable?: boolean;
    spamBusy?: boolean;
    onrestore?: () => void;
    restoreAvailable?: boolean;
    restoreBusy?: boolean;
  } = $props();

  type LoadState =
    | { kind: "loading" }
    | { kind: "loaded"; body: MessageBodyView }
    | { kind: "not_found" }
    | { kind: "error"; message: string };

  type SegmentState =
    | { kind: "ready"; segments: TextSegment[] }
    | { kind: "error"; message: string };

  type SaveState =
    | { kind: "saving" }
    | { kind: "saved"; filename: string }
    | { kind: "error"; message: string };

  let loadState = $state<LoadState>({ kind: "loading" });
  let replyOpening = $state(false);

  /** Информация о рассылке для открытого письма (нормализована в Rust). */
  let newsletter = $derived(
    loadState.kind === "loaded" ? (loadState.body.newsletter ?? null) : null,
  );
  let blockedOverride: boolean | null = $state(null);
  let senderBlocked = $derived(
    blockedOverride ?? (loadState.kind === "loaded" ? !!loadState.body.sender_blocked : false),
  );
  let blockBusy = $state(false);
  let blockNotice: { kind: "ok" | "error"; text: string } | null = $state(null);
  let unsub = $state(initialUnsubscribeState());

  function hostOf(url: string): string {
    try {
      return new URL(url).host;
    } catch {
      return "";
    }
  }

  function closeUnsubscribe() {
    const next = closeUnsubscribeMenu(unsub);
    if (next) unsub = next;
  }

  /** Явное нажатие «Отписаться»: при выключенном подтверждении сразу шлём POST. */
  function openUnsubscribe() {
    unsub = openUnsubscribeMenu(unsub);
    if (
      initialUnsubscribeAction(
        { one_click_confirm: oneClickConfirm },
        newsletter?.unsubscribe ?? null,
      ) === "send-one-click"
    ) {
      void runOneClick();
    }
  }

  function onDialogKeydown(event: KeyboardEvent) {
    if (event.key === "Escape") closeUnsubscribe();
  }

  async function toggleBlock() {
    if (blockBusy || loadState.kind !== "loaded" || !newsletter || !accountId) return;
    const email = newsletter.sender_email;
    if (!email) return;
    blockBusy = true;
    blockNotice = null;
    try {
      if (senderBlocked) {
        await unblockSender(accountId, email);
        blockedOverride = false;
        blockNotice = { kind: "ok", text: t("newsletter.unblockDone") };
      } else {
        await blockSender(accountId, email);
        blockedOverride = true;
        blockNotice = { kind: "ok", text: t("newsletter.blockDone") };
      }
    } catch (error) {
      blockNotice = {
        kind: "error",
        text: t("newsletter.blockError", { error: describe(error) }),
      };
    } finally {
      blockBusy = false;
    }
  }

  function browseNewsletter() {
    if (!newsletter || !onbrowse) return;
    if (newsletter.list_id) {
      onbrowse("list", newsletter.list_id, newsletter.list_name ?? newsletter.list_id);
    } else if (newsletter.sender_email) {
      onbrowse("sender", newsletter.sender_email, newsletter.sender_email);
    }
  }

  async function openArchive() {
    const url = newsletter?.archive_url;
    if (!url || loadState.kind !== "loaded") return;
    try {
      await openLink(url, loadState.body.id);
    } catch (error) {
      blockNotice = {
        kind: "error",
        text: t("newsletter.openError", { error: describe(error) }),
      };
    }
  }

  async function runOneClick() {
    if (loadState.kind !== "loaded") return;
    const started = beginOneClick(unsub);
    if (!started) return;
    unsub = started.state;
    const seq = started.seq;
    const messageIdAtStart = loadState.body.id;
    let outcome: UnsubscribeOutcome;
    try {
      const result = await newsletterOneClick(messageIdAtStart);
      if (result.status === "ok") {
        outcome = {
          kind: "ok",
          text: t("newsletter.oneClickOk", { status: String(result.http_status ?? 200) }),
        };
      } else if (result.code === "redirect_insecure" || result.code === "redirected") {
        outcome = { kind: "error", text: t("newsletter.oneClickRedirectStopped") };
      } else if (result.code === "redirect_cross_domain") {
        const host = result.redirect?.host;
        outcome = {
          kind: "error",
          text: host
            ? t("newsletter.oneClickRedirectCrossDomain", { host })
            : t("newsletter.oneClickRedirectStopped"),
        };
      } else if (result.code === "http_status") {
        outcome = {
          kind: "error",
          text: t("newsletter.oneClickHttpError", {
            status: String(result.http_status ?? ""),
          }),
        };
      } else if (result.code === "blocked_address" || result.code === "invalid_target") {
        outcome = { kind: "error", text: t("newsletter.oneClickBlocked") };
      } else if (result.status === "uncertain") {
        outcome = { kind: "uncertain", text: t("newsletter.oneClickUncertain") };
      } else {
        outcome = {
          kind: "error",
          text: t("newsletter.oneClickFailed", { reason: result.code }),
        };
      }
    } catch (error) {
      outcome = {
        kind: "error",
        text: t("newsletter.oneClickFailed", { reason: describe(error) }),
      };
    }
    if (destroyed) return;
    unsub = finishUnsubscribeOperation(unsub, seq, outcome);
  }

  async function openHttpsUnsubscribe() {
    const url = newsletter?.unsubscribe.https_url;
    if (!url || loadState.kind !== "loaded") return;
    const started = beginUnsubscribeOperation(unsub);
    if (!started) return;
    unsub = started.state;
    const seq = started.seq;
    const messageIdAtStart = loadState.body.id;
    let outcome: UnsubscribeOutcome;
    try {
      // Пользователь уже подтвердил открытие в диалоге — повторное нативное
      // подтверждение не показываем, проверка схемы в Rust остаётся.
      await openLink(url, messageIdAtStart, true);
      outcome = { kind: "ok", text: t("newsletter.unsubDone") };
    } catch (error) {
      outcome = {
        kind: "error",
        text: t("newsletter.openError", { error: describe(error) }),
      };
    }
    if (destroyed) return;
    unsub = finishUnsubscribeOperation(unsub, seq, outcome);
  }

  async function openMailtoUnsubscribe() {
    if (loadState.kind !== "loaded") return;
    const started = beginUnsubscribeOperation(unsub);
    if (!started) return;
    unsub = started.state;
    const seq = started.seq;
    const messageIdAtStart = loadState.body.id;
    let outcome: UnsubscribeOutcome;
    try {
      await newsletterOpenMailto(messageIdAtStart);
      outcome = { kind: "ok", text: t("newsletter.unsubDone") };
    } catch (error) {
      outcome = {
        kind: "error",
        text: t("newsletter.openError", { error: describe(error) }),
      };
    }
    if (destroyed) return;
    unsub = finishUnsubscribeOperation(unsub, seq, outcome);
  }

  function openReply(mode: "reply" | "reply_all" | "forward") {
    if (replyOpening || loadState.kind !== "loaded" || !onreply) return;
    // Быстрое повторное нажатие не открывает Composer дважды.
    replyOpening = true;
    try {
      onreply(mode, loadState.body);
    } finally {
      queueMicrotask(() => (replyOpening = false));
    }
  }
  /** Режим чтения при наличии обеих версий: HTML-документ или текст. */
  let view: "html" | "text" = $state("html");
  let segmentState: SegmentState = $state({ kind: "ready", segments: [] });
  let saveStates: Record<number, SaveState> = $state({});
  let linkNotice: string | null = $state(null);

  type RemoteImagesState =
    | { kind: "idle" }
    | { kind: "loading" }
    | { kind: "done"; loaded: number; failed: number; errors: string[] }
    | { kind: "error"; message: string };
  let remoteImages: RemoteImagesState = $state({ kind: "idle" });
  /** HTML с загруженными по запросу пользователя внешними изображениями. */
  let remoteHtml: string | null = $state(null);

  // Счётчики запросов: ответ устаревшего запроса не должен перезаписать состояние
  // после смены письма или представления.
  let requestSeq = 0;
  let openOpSeq = 0;
  let remoteSeq = 0;
  let segmentSeq = 0;
  let destroyed = false;

  onDestroy(() => {
    destroyed = true;
  });

  $effect(() => {
    const id = messageId;
    const seq = ++requestSeq;
    linkNotice = null;
    blockedOverride = null;
    blockNotice = null;
    // Сброс не должен читать `unsub` реактивно: иначе эффект зависит от
    // состояния, которое сам же меняет, и перезапускается бесконечно.
    unsub = resetUnsubscribeState(untrack(() => unsub));
    saveStates = {};
    remoteImages = { kind: "idle" };
    remoteHtml = null;
    remoteSeq++;

    if (id === null) {
      loadState = { kind: "loading" };
      return;
    }

    view = "html";
    loadState = { kind: "loading" };
    const op = ++openOpSeq;
    getMessageBody(id, op).then(
      (body) => {
        if (seq !== requestSeq || destroyed) return;
        loadState = { kind: "loaded", body };
        onopened?.(body.id);
      },
      (error: unknown) => {
        if (seq !== requestSeq || destroyed) return;
        if (isNotFound(error)) {
          loadState = { kind: "not_found" };
        } else {
          loadState = { kind: "error", message: describe(error) };
        }
      },
    );
  });

  // Сегменты ссылок готовятся в Rust: фронтенд не разбирает URL сам и не
  // вставляет HTML. Пока сегментов нет — показывается исходный текст целиком.
  $effect(() => {
    const text = textBody;
    const seq = ++segmentSeq;
    if (text.trim() === "") {
      segmentState = { kind: "ready", segments: [] };
      return;
    }
    splitTextLinks(text).then(
      (segments) => {
        if (seq !== segmentSeq || destroyed) return;
        segmentState = { kind: "ready", segments };
      },
      (error: unknown) => {
        if (seq !== segmentSeq || destroyed) return;
        segmentState = { kind: "error", message: describe(error) };
      },
    );
  });

  function isNotFound(error: unknown): boolean {
    return (
      typeof error === "object" &&
      error !== null &&
      "code" in error &&
      (error as { code?: unknown }).code === "not_found"
    );
  }

  function describe(error: unknown): string {
    if (typeof error === "object" && error !== null && "message" in error) {
      const message = (error as { message?: unknown }).message;
      if (typeof message === "string" && message !== "") return message;
    }
    if (typeof error === "string") return error;
    if (error instanceof Error) return error.message;
    return t("common.unknownError");
  }

  async function loadImages() {
    const id = body?.id;
    if (id === undefined || remoteImages.kind === "loading") return;
    const seq = ++remoteSeq;
    remoteImages = { kind: "loading" };
    try {
      const result = await loadRemoteImages(id);
      if (destroyed || seq !== remoteSeq) return;
      remoteHtml = result.html;
      remoteImages = {
        kind: "done",
        loaded: result.loaded,
        failed: result.failed,
        errors: result.errors,
      };
    } catch (error) {
      if (destroyed || seq !== remoteSeq) return;
      remoteImages = { kind: "error", message: describe(error) };
    }
  }

  // Автозагрузка использует тот же IPC `load_remote_images`, что и кнопка:
  // HTML, CSP и sandbox не меняются, CID-вложения не затрагиваются.
  $effect(() => {
    const current = body;
    if (!current) return;
    if (
      !shouldAutoLoadImages(
        { auto_load_images: autoLoadImages },
        current.has_remote_content === true,
        view,
      )
    ) {
      return;
    }
    if (remoteImages.kind !== "idle") return;
    void loadImages();
  });

  function loadedBody(s: LoadState): MessageBodyView | null {
    return s.kind === "loaded" ? s.body : null;
  }

  const body = $derived(loadedBody(loadState));
  const htmlDoc = $derived(remoteHtml ?? body?.html ?? null);
  const textBody = $derived(body?.text ?? "");
  const hasHtml = $derived(htmlDoc !== null && htmlDoc !== "");
  const hasText = $derived(textBody.trim() !== "");
  const inlineSegments = $derived(
    segmentState.kind === "ready" ? segmentState.segments : null,
  );

  /** Ссылка из текстовой версии проходит тот же IPC `open_link`, что и ссылка из
   *  HTML: Rust проверяет схему и спрашивает подтверждение перед открытием. */
  async function openTextLink(href: string) {
    const id = body?.id;
    if (id === undefined) return;
    linkNotice = null;
    try {
      await openLink(href, id);
    } catch (error) {
      if (destroyed) return;
      linkNotice = describe(error);
    }
  }

  async function save(attachmentId: number) {
    if (saveStates[attachmentId]?.kind === "saving") return;
    saveStates = { ...saveStates, [attachmentId]: { kind: "saving" } };
    try {
      const outcome = await saveAttachment(attachmentId);
      if (destroyed) return;
      if (outcome.status === "saved") {
        saveStates = {
          ...saveStates,
          [attachmentId]: { kind: "saved", filename: outcome.filename },
        };
      } else {
        const next = { ...saveStates };
        delete next[attachmentId];
        saveStates = next;
      }
    } catch (error) {
      if (destroyed) return;
      saveStates = {
        ...saveStates,
        [attachmentId]: { kind: "error", message: describe(error) },
      };
    }
  }
</script>

<section class="viewer" aria-label={t("viewer.aria")}>
  {#if messageId === null}
    <p class="placeholder">{t("viewer.selectPrompt")}</p>
  {:else if loadState.kind === "loading"}
    <div class="placeholder" role="status" aria-live="polite" aria-busy="true">
      <p class="placeholder-title">{t("viewer.loading")}</p>
    </div>
  {:else if loadState.kind === "not_found"}
    <div class="notice" role="status">
      <p class="placeholder-title">{t("viewer.notFoundTitle")}</p>
      <p class="placeholder-note">{t("viewer.notFoundNote")}</p>
    </div>
  {:else if loadState.kind === "error"}
    <div class="notice" role="alert">
      <p class="placeholder-title">{t("viewer.errorTitle")}</p>
      <p class="placeholder-note">{loadState.message}</p>
    </div>
  {:else if body}
    <header class="viewer-header">
      <h2>{body.subject}</h2>
      <div class="meta">
        <span class="from">{formatAddress(body.from)}</span>
        <time datetime={body.sent_at}>{formatFullDate(body.sent_at)}</time>
      </div>
      <div class="to">{t("viewer.to", { addresses: body.to.map(formatAddress).join(", ") })}</div>
      {#if loadState.kind === "loaded" && onreply}
        <div class="toolbar" role="group" aria-label={t("viewer.replyGroup")}>
          <div class="action-row">
            <button
              type="button"
              class="archive-button primary-button"
              disabled={replyOpening}
              onclick={() => openReply("reply")}
            >
              {t("viewer.reply")}
            </button>
            <button
              type="button"
              class="archive-button"
              disabled={replyOpening}
              onclick={() => openReply("reply_all")}
            >
              {t("viewer.replyAll")}
            </button>
            <button
              type="button"
              class="archive-button"
              disabled={replyOpening}
              onclick={() => openReply("forward")}
            >
              {t("viewer.forward")}
            </button>
          </div>
          {#if (archiveAvailable && onarchive) || (deleteAvailable && ondelete) || (unreadAvailable && onunread) || (spamAvailable && onspam) || (restoreAvailable && onrestore)}
            <div class="action-row">
              {#if archiveAvailable && onarchive}
                <button
                  type="button"
                  class="archive-button"
                  disabled={archiveBusy}
                  onclick={onarchive}
                >
                  {archiveBusy ? t("bulk.archiving") : t("bulk.archive")}
                </button>
              {/if}
              {#if unreadAvailable && onunread}
                <button
                  type="button"
                  class="archive-button"
                  disabled={unreadBusy}
                  onclick={onunread}
                >
                  {unreadBusy ? t("bulk.working") : t("bulk.markUnread")}
                </button>
              {/if}
              {#if spamAvailable && onspam}
                <button
                  type="button"
                  class="archive-button"
                  disabled={spamBusy}
                  onclick={onspam}
                >
                  {spamBusy ? t("bulk.working") : t("bulk.spam")}
                </button>
              {/if}
              {#if restoreAvailable && onrestore}
                <button
                  type="button"
                  class="archive-button"
                  disabled={restoreBusy}
                  onclick={onrestore}
                >
                  {restoreBusy ? t("bulk.working") : t("bulk.restore")}
                </button>
              {/if}
              {#if deleteAvailable && ondelete}
                <button
                  type="button"
                  class="archive-button danger-button"
                  disabled={deleteBusy}
                  onclick={ondelete}
                >
                  {deleteBusy ? t("bulk.working") : t("bulk.trash")}
                </button>
              {/if}
            </div>
          {/if}
          {#if unarchiveAvailable && onunarchive}
            <div class="action-row">
              <button
                type="button"
                class="archive-button"
                disabled={unarchiveBusy}
                onclick={onunarchive}
              >
                {unarchiveBusy ? t("bulk.unarchiving") : t("bulk.unarchive")}
              </button>
            </div>
          {/if}
          {#if hasHtml && hasText}
            <div class="view-switch" role="group" aria-label={t("viewer.versionAria")}>
              <button
                type="button"
                aria-pressed={view === "html"}
                class:active={view === "html"}
                onclick={() => (view = "html")}
              >
                {t("common.html")}
              </button>
              <button
                type="button"
                aria-pressed={view === "text"}
                class:active={view === "text"}
                onclick={() => (view = "text")}
              >
                {t("common.text")}
              </button>
            </div>
          {/if}
        </div>
      {:else if hasHtml && hasText}
        <div class="toolbar">
          <div class="view-switch" role="group" aria-label={t("viewer.versionAria")}>
            <button
              type="button"
              aria-pressed={view === "html"}
              class:active={view === "html"}
              onclick={() => (view = "html")}
            >
              {t("common.html")}
            </button>
            <button
              type="button"
              aria-pressed={view === "text"}
              class:active={view === "text"}
              onclick={() => (view = "text")}
            >
              {t("common.text")}
            </button>
          </div>
        </div>
      {/if}
      {#if archiveHint}
        <p class="archive-hint" role="status">{archiveHint}</p>
      {:else if deleteHint}
        <p class="archive-hint" role="status">{deleteHint}</p>
      {:else if unarchiveHint}
        <p class="archive-hint" role="status">{unarchiveHint}</p>
      {/if}
      {#if newsletter && loadState.kind === "loaded"}
        <details class="newsletter" aria-label={t("newsletter.title")}>
          <summary>
            <span class="newsletter-title">{t("newsletter.title")}</span>
            {#if newsletter.list_name}
              <span class="newsletter-name">{newsletter.list_name}</span>
            {/if}
            {#if senderBlocked}
              <span class="newsletter-blocked">{t("newsletter.blockedBadge")}</span>
            {/if}
          </summary>
          <div class="newsletter-body">
            <div class="newsletter-meta">
              {#if newsletter.list_id}
                <span class="newsletter-line">{t("newsletter.listId", { id: newsletter.list_id })}</span>
              {/if}
              {#if newsletter.sender_email}
                <span class="newsletter-line">
                  {t("newsletter.sender", { email: newsletter.sender_email })}
                </span>
              {/if}
            </div>
            <div class="action-row newsletter-actions" role="group" aria-label={t("newsletter.title")}>
              {#if newsletter.unsubscribe.one_click ||
                newsletter.unsubscribe.https_url ||
                newsletter.unsubscribe.mailto}
                <button
                  type="button"
                  class="archive-button"
                  onclick={openUnsubscribe}
                >
                  {t("newsletter.unsubscribe")}
                </button>
              {:else}
                <span class="archive-hint">{t("newsletter.unsubUnavailable")}</span>
              {/if}
              {#if onbrowse && (newsletter.list_id || newsletter.sender_email)}
                <button type="button" class="archive-button" onclick={browseNewsletter}>
                  {newsletter.list_id
                    ? t("newsletter.browse")
                    : t("newsletter.browseBySender")}
                </button>
              {/if}
              {#if accountId && newsletter.sender_email}
                <button
                  type="button"
                  class="archive-button"
                  class:danger-button={!senderBlocked}
                  disabled={blockBusy}
                  onclick={() => void toggleBlock()}
                >
                  {blockBusy
                    ? t("newsletter.working")
                    : senderBlocked
                      ? t("newsletter.unblockSender")
                      : t("newsletter.blockSender")}
                </button>
              {/if}
              {#if newsletter.archive_url}
                <button type="button" class="archive-button" onclick={() => void openArchive()}>
                  {t("newsletter.archive")}
                </button>
              {/if}
            </div>
            {#if blockNotice}
              <p
                class="archive-hint newsletter-notice"
                class:error={blockNotice.kind === "error"}
                role={blockNotice.kind === "error" ? "alert" : "status"}
              >
                {blockNotice.text}
              </p>
            {/if}
          </div>
        </details>
      {/if}
      {#if linkNotice}
        <p class="link-notice" role="alert">
          {t("viewer.linkError", { error: linkNotice })}
        </p>
      {/if}
    </header>

    {#if body.has_remote_content && view === "html" && remoteImages.kind !== "done"}
      <div class="remote-images" role="status">
        <span>{t("viewer.remoteBlocked")}</span>
        <button
          type="button"
          class="remote-load"
          disabled={remoteImages.kind === "loading"}
          onclick={() => void loadImages()}
        >
          {remoteImages.kind === "loading"
            ? t("viewer.loadingImages")
            : t("viewer.loadImages")}
        </button>
      </div>
    {/if}
    {#if remoteImages.kind === "error"}
      <p class="link-notice" role="alert">
        {t("viewer.imagesError", { error: remoteImages.message })}
      </p>
    {/if}
    {#if remoteImages.kind === "done"}
      {#if remoteImages.failed > 0}
        <p class="remote-status" role="status">
          {t("viewer.imagesPartial", {
            loaded: remoteImages.loaded,
            failed: remoteImages.failed,
          })}
        </p>
      {:else}
        <p class="remote-status" role="status">
          {t("viewer.imagesLoaded", { loaded: remoteImages.loaded })}
        </p>
      {/if}
    {/if}

    <div class="body">
      {#if htmlDoc && view === "html"}
        <!-- Полный HTML-документ приходит из Rust (frame_document с CSP);
             фронтенд его не собирает. Перехват ссылок внутри MessageFrame. -->
        <MessageFrame html={htmlDoc} title={body.subject} messageId={body.id} />
      {:else if hasText}
        <div class="text">
          {#if inlineSegments}
            {#each inlineSegments as segment, index (index)}
              {#if segment.type === "link"}
                <a
                  class="text-link"
                  href={segment.href}
                  rel="noopener noreferrer"
                  onclick={(event) => {
                    event.preventDefault();
                    void openTextLink(segment.href);
                  }}
                >{segment.text}</a>
              {:else}{segment.text}{/if}
            {/each}
          {:else}
            {textBody}
          {/if}
        </div>
      {:else}
        <p class="placeholder-note">{t("viewer.noText")}</p>
      {/if}
    </div>

    {#if body.attachments.length > 0}
      <footer class="attachments" aria-label={t("viewer.attachmentsAria")}>
        <span class="attachments-label">
          {t("viewer.attachmentsCount", { count: body.attachments.length })}
        </span>
        <ul class="attachment-list">
          {#each body.attachments as attachment (attachment.id)}
            {@const state = saveStates[attachment.id]}
            <li class="attachment">
              <span class="attachment-info">
                <span class="attachment-name" title={attachment.filename}>
                  {attachment.filename}
                </span>
                <span class="attachment-meta">
                  {attachment.mime || t("viewer.unknownType")} · {formatBytes(attachment.size)}
                </span>
              </span>
              <button
                type="button"
                class="attachment-save"
                disabled={state?.kind === "saving"}
                aria-label={t("viewer.saveAttachmentAria", { filename: attachment.filename })}
                onclick={() => save(attachment.id)}
              >
                {state?.kind === "saving" ? t("common.saving") : t("common.save")}
              </button>
              {#if state?.kind === "saved"}
                <span class="attachment-status ok" role="status">
                  {t("common.saved", { filename: state.filename })}
                </span>
              {:else if state?.kind === "error"}
                <span class="attachment-status error" role="alert">{state.message}</span>
              {/if}
            </li>
          {/each}
        </ul>
      </footer>
    {/if}
    {#if unsub.open && newsletter && body}
      <!-- Own modal instead of browser alert/confirm; Escape closes it. -->
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div
        class="dialog-backdrop"
        role="presentation"
        onclick={(event) => {
          if (event.target === event.currentTarget) closeUnsubscribe();
        }}
        onkeydown={onDialogKeydown}
      >
        <div
          class="dialog"
          role="dialog"
          aria-modal="true"
          aria-labelledby="unsub-dialog-title"
        >
          <h3 id="unsub-dialog-title">{t("newsletter.unsubscribeAria")}</h3>
          <p class="dialog-intro">{t("newsletter.unsubscribeIntro")}</p>

          {#if newsletter.unsubscribe.one_click && newsletter.unsubscribe.https_url}
            <div class="dialog-option">
              <h4>{t("newsletter.oneClickTitle")}</h4>
              <p>
                {t("newsletter.oneClickNote", {
                  host: hostOf(newsletter.unsubscribe.https_url),
                })}
              </p>
              <button
                type="button"
                class="archive-button primary"
                disabled={unsub.busy || unsub.attempted}
                onclick={() => void runOneClick()}
              >
                {unsub.busy ? t("newsletter.working") : t("newsletter.oneClickAction")}
              </button>
            </div>
          {/if}

          {#if newsletter.unsubscribe.https_url}
            <div class="dialog-option">
              <h4>{t("newsletter.httpsTitle")}</h4>
              <p>
                {t("newsletter.httpsNote", {
                  host: hostOf(newsletter.unsubscribe.https_url),
                })}
              </p>
              <button
                type="button"
                class="archive-button"
                disabled={unsub.busy}
                onclick={() => void openHttpsUnsubscribe()}
              >
                {t("newsletter.httpsAction")}
              </button>
            </div>
          {/if}

          {#if newsletter.unsubscribe.mailto}
            <div class="dialog-option">
              <h4>{t("newsletter.mailtoTitle")}</h4>
              <p>{t("newsletter.mailtoTo", { address: newsletter.unsubscribe.mailto.address })}</p>
              <p>
                {t("newsletter.mailtoSubject", {
                  subject:
                    newsletter.unsubscribe.mailto.subject || t("newsletter.mailtoEmpty"),
                })}
              </p>
              <p class="dialog-body-line">
                {t("newsletter.mailtoBody", {
                  body: newsletter.unsubscribe.mailto.body || t("newsletter.mailtoEmpty"),
                })}
              </p>
              <p class="dialog-note">{t("newsletter.mailtoNote")}</p>
              <button
                type="button"
                class="archive-button"
                disabled={unsub.busy}
                onclick={() => void openMailtoUnsubscribe()}
              >
                {t("newsletter.mailtoAction")}
              </button>
            </div>
          {/if}

          {#if unsub.outcome}
            <p
              class="dialog-outcome"
              class:ok={unsub.outcome.kind === "ok"}
              class:error={unsub.outcome.kind !== "ok"}
              role={unsub.outcome.kind === "ok" ? "status" : "alert"}
            >
              {unsub.outcome.text}
            </p>
          {/if}

          <div class="dialog-actions">
            <button
              type="button"
              class="archive-button"
              disabled={unsub.busy}
              onclick={closeUnsubscribe}
            >
              {t("newsletter.close")}
            </button>
          </div>
        </div>
      </div>
    {/if}
  {/if}
</section>

<style>
  .viewer {
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    background: var(--bg);
    overflow: hidden;
  }

  .viewer-header {
    min-width: 0;
    padding: 12px 24px 10px;
    border-bottom: 1px solid var(--border);
  }

  h2 {
    margin: 0 0 6px;
    font-size: 17px;
    font-weight: 600;
    line-height: 1.3;
    overflow-wrap: anywhere;
  }

  .meta {
    display: flex;
    flex-wrap: wrap;
    justify-content: space-between;
    gap: 2px 12px;
    color: var(--text-muted);
    font-size: 13px;
  }

  .from {
    flex: 1 1 180px;
    min-width: 0;
    font-weight: 500;
    color: var(--text);
    overflow-wrap: anywhere;
  }

  time {
    flex: none;
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }

  .to {
    margin-top: 2px;
    color: var(--text-dim);
    font-size: 12px;
    overflow-wrap: anywhere;
  }

  .toolbar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px 10px;
    margin-top: 10px;
  }

  .view-switch {
    display: inline-flex;
    gap: 2px;
    margin-left: auto;
    padding: 2px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--bg-elevated);
  }

  .view-switch button {
    min-height: 30px;
    padding: 5px 12px;
    border-radius: 6px;
    color: var(--text-muted);
    font-size: 12.5px;
    transition: background-color 120ms ease-out, color 120ms ease-out;
  }

  .view-switch button:hover {
    background: var(--bg-hover);
    color: var(--text);
  }

  .view-switch button:active {
    background: var(--bg-active);
  }

  .view-switch button:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 1px;
  }

  .view-switch button.active {
    background: var(--accent-soft);
    color: var(--text);
  }

  .link-notice {
    margin: 8px 0 0;
    color: var(--danger);
    font-size: 12.5px;
    overflow-wrap: anywhere;
  }

  .archive-hint {
    margin: 6px 0 0;
    color: var(--text-dim);
    font-size: 12.5px;
    overflow-wrap: anywhere;
  }

  .primary-button {
    border-color: var(--accent);
    color: var(--text);
    background: var(--accent-soft);
    font-weight: 500;
  }

  .action-row {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }

  .danger-button {
    color: var(--danger);
  }

  .archive-button {
    min-height: 30px;
    padding: 5px 14px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--bg-elevated);
    color: var(--text);
    font-size: 12.5px;
    cursor: pointer;
  }

  .archive-button:hover:not(:disabled) {
    background: var(--bg-hover);
  }

  .archive-button:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 1px;
  }

  .archive-button:disabled {
    opacity: 0.6;
    cursor: default;
  }

  .newsletter-blocked {
    color: var(--danger);
    font-size: 12px;
  }

  .newsletter {
    margin-top: 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--bg-elevated);
  }

  .newsletter summary {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    padding: 7px 12px;
    cursor: pointer;
    list-style: none;
    user-select: none;
  }

  .newsletter summary::-webkit-details-marker {
    display: none;
  }

  .newsletter summary::before {
    content: "▸";
    color: var(--text-dim);
    font-size: 11px;
    transition: transform 120ms ease-out;
  }

  .newsletter[open] summary::before {
    transform: rotate(90deg);
  }

  .newsletter summary:hover {
    background: var(--bg-hover);
    border-radius: var(--radius);
  }

  .newsletter summary:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: -2px;
    border-radius: var(--radius);
  }

  .newsletter-title {
    color: var(--text-muted);
    font-size: 11.5px;
    text-transform: uppercase;
    letter-spacing: 0.04em;
  }

  .newsletter summary .newsletter-name {
    color: var(--text-muted);
    font-weight: 400;
    font-size: 12.5px;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .newsletter-body {
    padding: 0 12px 10px;
  }

  .newsletter-meta {
    display: flex;
    flex-direction: column;
    gap: 2px;
    margin: 0 0 8px;
    font-size: 12.5px;
    color: var(--text-muted);
    overflow-wrap: anywhere;
  }

  .newsletter-name {
    color: var(--text);
    font-weight: 600;
  }

  .newsletter-notice.error {
    color: var(--danger);
  }

  .dialog-backdrop {
    position: fixed;
    inset: 0;
    z-index: 50;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 16px;
    background: rgba(0, 0, 0, 0.55);
  }

  .dialog {
    width: min(520px, 100%);
    max-height: 85vh;
    overflow-y: auto;
    padding: 16px 18px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--bg-panel);
    color: var(--text);
    font-size: 13px;
  }

  .dialog h3 {
    margin: 0 0 6px;
    font-size: 15px;
  }

  .dialog h4 {
    margin: 0 0 4px;
    font-size: 13px;
  }

  .dialog-intro,
  .dialog-note {
    margin: 0 0 8px;
    color: var(--text-muted);
  }

  .dialog-option {
    margin: 10px 0;
    padding: 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--bg-elevated);
  }

  .dialog-option p {
    margin: 0 0 6px;
    overflow-wrap: anywhere;
  }

  .dialog-body-line {
    white-space: pre-wrap;
  }

  .dialog-outcome {
    margin: 10px 0 0;
    overflow-wrap: anywhere;
  }

  .dialog-outcome.ok {
    color: var(--text);
  }

  .dialog-outcome.error {
    color: var(--danger);
  }

  .dialog-actions {
    display: flex;
    justify-content: flex-end;
    margin-top: 12px;
  }

  .archive-button.primary {
    border-color: var(--accent);
    background: var(--accent-soft);
  }

  .remote-images {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    margin: 6px 24px 0;
    padding: 5px 10px;
    border: 1px solid var(--border);
    border-radius: 8px;
    background: var(--surface-2, transparent);
    font-size: 12px;
    color: var(--text-dim);
  }

  .remote-load {
    padding: 4px 10px;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--surface, transparent);
    color: var(--text);
    font: inherit;
    cursor: pointer;
  }

  .remote-load:disabled {
    opacity: 0.6;
    cursor: default;
  }

  .remote-status {
    margin: 6px 12px 0;
    font-size: 12px;
    color: var(--text-dim);
  }

  .body {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
    padding: 0;
    overflow-x: hidden;
    overflow-y: auto;
  }

  /* Текстовая версия читается как колонка; HTML-кадру оставляем всю высоту. */
  .text {
    margin: 0;
    padding: 20px 24px;
    max-width: 78ch;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    word-break: break-word;
    line-height: 1.55;
  }

  .text-link {
    color: var(--accent);
    text-decoration: underline;
    text-underline-offset: 2px;
    cursor: pointer;
  }

  .text-link:hover {
    color: var(--text);
  }

  .text-link:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
    border-radius: 2px;
  }

  .attachments {
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-width: 0;
    max-height: 34%;
    overflow-y: auto;
    padding: 12px 24px 18px;
    border-top: 1px solid var(--border);
  }

  .attachments-label {
    color: var(--text-dim);
    font-size: 12px;
    text-transform: uppercase;
    letter-spacing: 0.04em;
  }

  .attachment-list {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .attachment {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 10px;
    min-width: 0;
    padding: 8px 10px;
    border-radius: var(--radius);
    background: var(--bg-elevated);
    border: 1px solid var(--border);
  }

  .attachment-info {
    display: flex;
    flex-direction: column;
    flex: 1 1 180px;
    min-width: 0;
    gap: 2px;
  }

  .attachment-name {
    font-size: 13px;
    color: var(--text);
    overflow-wrap: anywhere;
  }

  .attachment-meta {
    font-size: 12px;
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
    overflow-wrap: anywhere;
  }

  .attachment-save {
    flex: none;
    min-height: 32px;
    padding: 5px 12px;
    border-radius: 6px;
    border: 1px solid var(--border);
    background: var(--bg-panel);
    color: var(--text);
    font-size: 12.5px;
    transition: background-color 120ms ease-out;
  }

  .attachment-save:hover:not(:disabled) {
    background: var(--bg-hover);
  }

  .attachment-save:active:not(:disabled) {
    background: var(--bg-active);
  }

  .attachment-save:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 1px;
  }

  .attachment-save:disabled {
    opacity: 0.6;
    cursor: default;
  }

  .attachment-status {
    flex: 1 1 100%;
    font-size: 12px;
    overflow-wrap: anywhere;
  }

  .attachment-status.ok {
    color: var(--text-muted);
  }

  .attachment-status.error {
    color: var(--danger);
  }

  .placeholder,
  .notice {
    margin: auto;
    max-width: 46ch;
    padding: 0 24px;
    text-align: center;
    overflow-wrap: anywhere;
  }

  .placeholder-title {
    margin: 0 0 6px;
    color: var(--text-muted);
  }

  .placeholder-note {
    margin: 0;
    color: var(--text-dim);
    font-size: 12.5px;
  }
</style>
