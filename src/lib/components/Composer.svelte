<script lang="ts">
  import { onMount, untrack } from "svelte";

  import {
    attachmentTypeLabel,
    attachmentsTotalSize,
    chooseAttachmentFiles,
    composeValidationErrors,
    draftFromDraftView,
    draftToContentInput,
    emptyDraft,
    formatAddress,
    formatByteSize,
    hasAddress,
    importAttachmentCandidates,
    isDraftDirty,
    mergeAttachment,
    parseRecipients,
    removeRecipient,
    toOutgoingMessage,
    type AttachmentImportError,
    type ComposeAddress,
    type ComposeDraft,
    type RecipientField,
  } from "../compose";
  import {
    attachDraftFile,
    deleteDraft,
    getDraft,
    listDraftAttachments,
    pickAttachmentFiles,
    removeDraftAttachment,
    saveDraft,
    sendMessage,
    syncDraft,
  } from "../api";
  import { DraftAutosave, type AutosaveStatus } from "../draftAutosave";
  import { t } from "../i18n";
  import { accountCanSend, canAttemptSend, gmailCanWrite, hasBodyContent, toOutgoingInput } from "../mailSend";
  import type { AccountView, DraftAttachmentView, DraftContentInput, SentCopy } from "../types";
  import BodyEditor from "./BodyEditor.svelte";

  type SaveSnapshot = { accountId: string; content: DraftContentInput };

  type SendState =
    | { kind: "idle" }
    | { kind: "sending" }
    | { kind: "sent"; copy: SentCopy; cleanupPending: boolean }
    | { kind: "indeterminate"; detail: string }
    | { kind: "error"; text: string };

  let {
    accounts,
    initialAccountId = null,
    initialDraft = null,
    draftId = null,
    onclose,
    ondraftchange,
  }: {
    accounts: AccountView[];
    initialAccountId?: string | null;
    /** Подготовленный Reply/Reply All/Forward; действует только если нет draftId. */
    initialDraft?: ComposeDraft | null;
    /** Открыть существующий черновик; null — новый. */
    draftId?: string | null;
    onclose: () => void;
    /** Уведомляет App о создании/сохранении/удалении черновика. */
    ondraftchange?: (draftId: string | null) => void;
  } = $props();

  const initialAccount = untrack(
    () => accounts.find((account) => account.id === initialAccountId) ?? accounts[0] ?? null,
  );

  let draft = $state<ComposeDraft>(
    untrack(() => {
      const prepared = initialDraft;
      const account = initialAccount;
      return draftId === null && prepared !== null
        ? { ...prepared, accountId: account?.id ?? prepared.accountId }
        : emptyDraft(account?.id ?? null);
    }),
  );
  let inputs = $state<Record<RecipientField, string>>({ to: "", cc: "", bcc: "" });
  let fieldErrors = $state<Record<RecipientField, string | null>>({
    to: null,
    cc: null,
    bcc: null,
  });
  let showCc = $state(false);
  let showBcc = $state(false);
  let confirmCloseError = $state(false);
  let confirmDeleteDraft = $state(false);
  let deletingDraft = $state(false);
  let loadError = $state<string | null>(null);
  let saveStatus = $state<AutosaveStatus>("idle");
  let saveError = $state<string | null>(null);
  let syncError = $state<string | null>(null);
  let attemptedSend = $state(false);
  let sendNotice = $state<string | null>(null);
  let sendState = $state<SendState>({ kind: "idle" });
  const sending = $derived(sendState.kind === "sending");

  /* Вложения (Этап 6.5): метаданные живут в SQLite у черновика, содержимое —
     в BlobStore; список восстанавливается из backend при открытии. */
  let attachments = $state<DraftAttachmentView[]>([]);
  let attaching = $state(false);
  let attachError = $state<string | null>(null);
  let removingAttachmentId = $state<number | null>(null);
  const attachmentsTotal = $derived(attachmentsTotalSize(attachments));
  const attachmentsLocked = $derived(
    attaching || sending || sendState.kind === "sent" || confirmCloseError || deletingDraft,
  );

  /** Гарантирует существование черновика в SQLite и возвращает его ID. */
  async function ensureDraftId(): Promise<string | null> {
    if (currentDraftId !== null) return currentDraftId;
    const snapshot = currentSnapshot();
    if (!snapshot || !snapshot.accountId) {
      attachError = t("compose.accountMissing");
      return null;
    }
    await persistSnapshot(snapshot);
    return currentDraftId;
  }

  function attachmentErrorText(error: AttachmentImportError): string {
    switch (error.kind) {
      case "tooMany":
        return t("compose.attachTooMany", { count: error.count });
      case "tooLarge":
        return t("compose.attachTooLarge", {
          name: error.name,
          size: formatByteSize(error.limitBytes),
        });
      case "totalExceeded":
        return t("compose.attachTotalExceeded", {
          total: formatByteSize(error.limitBytes),
        });
      case "failed":
        return t("compose.attachFailed", { error: error.error });
    }
  }

  async function openAttachmentPicker() {
    if (attaching || attachmentsLocked) return;
    attachError = null;
    // Системное окно открывает нативный диалог Windows через IPC: пикер
    // WebView2 для скрытого <input type="file"> в сборке Tauri не открывается.
    const outcome = await chooseAttachmentFiles(pickAttachmentFiles);
    if (outcome.status === "cancelled") return;
    if (outcome.status === "failed") {
      console.error("attachment picker failed:", outcome.error);
      attachError = t("compose.attachPickerFailed", { error: outcome.error });
      return;
    }
    attaching = true;
    try {
      const draftKey = await ensureDraftId();
      if (draftKey === null) return;
      const result = await importAttachmentCandidates(
        outcome.files,
        attachments.length,
        attachmentsTotal,
        async (fileName, mimeType, bytes) => {
          // Backend сам нормализует имя, определяет MIME и проверяет лимиты;
          // дубликат возвращает существующую запись — без повтора в списке.
          const saved = await attachDraftFile(draftKey, fileName, mimeType, bytes);
          attachments = mergeAttachment(attachments, saved);
          return saved;
        },
      );
      if (result.error) attachError = attachmentErrorText(result.error);
    } catch (error) {
      attachError = t("compose.attachFailed", { error: errorText(error) });
    } finally {
      attaching = false;
    }
  }

  async function removeAttachment(id: number) {
    const draftKey = currentDraftId;
    if (draftKey === null || removingAttachmentId !== null || attachmentsLocked) return;
    removingAttachmentId = id;
    attachError = null;
    try {
      await removeDraftAttachment(draftKey, id);
      attachments = attachments.filter((item) => item.id !== id);
    } catch (error) {
      attachError = t("compose.attachFailed", { error: errorText(error) });
    } finally {
      removingAttachmentId = null;
    }
  }

  /** Устойчивый ID активного черновика (null — ещё не сохранён). */
  let currentDraftId = $state<string | null>(untrack(() => draftId));
  let currentRevision: number | null = null;
  /** Готовность к автосохранению: после восстановления полей из БД. */
  let ready = $state(untrack(() => draftId) === null);
  let lastScheduled = "";
  let syncTimer: ReturnType<typeof setTimeout> | null = null;

  const autosave = new DraftAutosave<SaveSnapshot>({
    delayMs: 800,
    save: persistSnapshot,
    onStatus: (status, error) => {
      saveStatus = status;
      saveError = error;
    },
  });

  function clearSyncTimer() {
    if (syncTimer !== null) {
      clearTimeout(syncTimer);
      syncTimer = null;
    }
  }

  function scheduleServerSync(id: string) {
    clearSyncTimer();
    syncTimer = setTimeout(() => {
      syncTimer = null;
      const previous = serverSyncTask;
      const task = (async () => {
        if (previous) await previous;
        await runServerSync(id);
      })();
      serverSyncTask = task;
      void task.finally(() => {
        if (serverSyncTask === task) serverSyncTask = null;
      });
    }, 1500);
  }

  let serverSyncTask: Promise<void> | null = null;

  async function refreshCurrentRevisionIfUnchanged(id: string) {
    if (currentDraftId !== id || autosave.hasUnsaved) return;
    const latest = await getDraft(id);
    if (latest.sendState !== "active") return;
    const local = currentSnapshot();
    const persisted = { accountId: latest.accountId, content: draftToContentInput(draftFromDraftView(latest)) };
    if (local && JSON.stringify(local) === JSON.stringify(persisted)) {
      currentRevision = latest.contentRevision;
    }
  }

  async function runServerSync(id: string) {
    if (currentDraftId !== id || sendState.kind === "sent") return;
    const account = accounts.find((item) => item.id === draft.accountId) ?? null;
    // Gmail без подтверждённого gmail.modify синхронизировать черновик не может.
    if (account?.backend === "gmail_rest" && !gmailCanWrite(account)) return;
    try {
      const state = await syncDraft(id);
      if (currentDraftId !== id) return;
      syncError = state.kind === "synced" ? null : state.reason;
      await refreshCurrentRevisionIfUnchanged(id);
    } catch (error) {
      if (currentDraftId === id) syncError = errorText(error);
    }
  }

  /** Сохраняет снимок локально; ID черновика появляется после первого сохранения. */
  async function persistSnapshot(snapshot: SaveSnapshot): Promise<void> {
    if (!snapshot.accountId) {
      throw new Error(t("compose.accountMissing"));
    }
    const saved = await saveDraft(snapshot.accountId, currentDraftId, snapshot.content, currentRevision);
    currentRevision = saved.contentRevision;
    if (currentDraftId === null) {
      currentDraftId = saved.id;
    }
    ondraftchange?.(saved.id);
    scheduleServerSync(saved.id);
  }

  function currentSnapshot(): SaveSnapshot | null {
    if (!draft.accountId) return null;
    return { accountId: draft.accountId, content: draftToContentInput(draft) };
  }

  /** Ставит текущее состояние в очередь сохранения, если оно изменилось. */
  function syncSnapshotNow(): void {
    if (sendState.kind === "sent" || sendState.kind === "indeterminate" || sending) return;
    const snapshot = currentSnapshot();
    if (!snapshot) return;
    const serialized = JSON.stringify(snapshot);
    if (serialized === lastScheduled) return;
    // Пустой новый черновик не создаём — только при наличии содержимого.
    if (currentDraftId === null && !isDraftDirty(draft)) {
      lastScheduled = serialized;
      return;
    }
    lastScheduled = serialized;
    autosave.schedule(snapshot);
  }

  let dialog = $state<HTMLDivElement | null>(null);
  let toInputEl = $state<HTMLInputElement | null>(null);

  const ccVisible = $derived(showCc || draft.cc.length > 0);
  const bccVisible = $derived(showBcc || draft.bcc.length > 0);

  const selectedAccount = $derived(
    accounts.find((account) => account.id === draft.accountId) ?? null,
  );
  const fromAddress = $derived<ComposeAddress | null>(
    selectedAccount
      ? { name: selectedAccount.displayName, email: selectedAccount.email }
      : null,
  );
  const outgoing = $derived(toOutgoingMessage(draft, fromAddress));
  const validation = $derived(composeValidationErrors(outgoing));

  function commitField(field: RecipientField) {
    const raw = inputs[field].trim();
    if (!raw) {
      fieldErrors[field] = null;
      return;
    }
    const parsed = parseRecipients(raw);
    for (const address of parsed.addresses) {
      if (!hasAddress(draft[field], address)) draft[field].push(address);
    }
    if (parsed.invalid.length > 0) {
      inputs[field] = parsed.invalid.join(", ");
      fieldErrors[field] = t("compose.invalidRecipient", {
        value: parsed.invalid.join(", "),
      });
    } else {
      inputs[field] = "";
      fieldErrors[field] = null;
    }
  }

  function commitAll() {
    commitField("to");
    commitField("cc");
    commitField("bcc");
  }

  function onRecipientKeydown(event: KeyboardEvent, field: RecipientField) {
    if (event.key === "Enter" || event.key === "," || event.key === ";") {
      event.preventDefault();
      commitField(field);
      return;
    }
    if (
      event.key === "Backspace" &&
      inputs[field] === "" &&
      draft[field].length > 0
    ) {
      removeRecipient(draft, field, draft[field].length - 1);
      return;
    }
    if (event.key === "Tab" && inputs[field].trim() !== "") {
      commitField(field);
    }
  }

  function onRecipientInput(field: RecipientField) {
    if (fieldErrors[field]) fieldErrors[field] = null;
  }

  function addAndFocus(field: "cc" | "bcc") {
    if (field === "cc") showCc = true;
    else showBcc = true;
    const input = document.querySelector<HTMLInputElement>(`[data-recipient="${field}"]`);
    input?.focus();
  }

  function errorText(error: unknown): string {
    if (
      typeof error === "object" &&
      error !== null &&
      "message" in error &&
      typeof (error as { message: unknown }).message === "string"
    ) {
      return (error as { message: string }).message;
    }
    if (typeof error === "string") return error;
    if (error instanceof Error) return error.message;
    return t("common.unknownError");
  }

  function closeComposer() {
    clearSyncTimer();
    autosave.cancel();
    onclose();
  }

  function forceClose() {
    confirmCloseError = false;
    autosave.cancel();
    onclose();
  }

  /**
   * Закрытие Composer: сначала дожидаемся сохранения последних изменений.
   * Если сохранить не удалось — предупреждаем и не закрываем молча.
   */
  async function requestClose() {
    if (sending) return;
    if (sendState.kind === "indeterminate") {
      closeComposer();
      return;
    }
    if (sendState.kind === "sent") {
      closeComposer();
      return;
    }
    if (loadError) {
      closeComposer();
      return;
    }
    commitAll();
    const typed = Object.values(inputs).some((value) => value.trim() !== "");
    if (isDraftDirty(draft) || typed) {
      autosave.schedule(currentSnapshot() ?? { accountId: "", content: draftToContentInput(draft) });
    }
    const result = await autosave.flush();
    if (!result.ok) {
      confirmCloseError = true;
      return;
    }
    closeComposer();
  }

  function keepEditing() {
    confirmCloseError = false;
    confirmDeleteDraft = false;
    toInputEl?.focus();
  }

  async function removeDraft() {
    if (deletingDraft || sending || currentDraftId === null) return;
    deletingDraft = true;
    const id = currentDraftId;
    clearSyncTimer();
    autosave.cancel();
    try {
      await deleteDraft(id);
      confirmDeleteDraft = false;
      ondraftchange?.(null);
      onclose();
    } catch (error) {
      confirmDeleteDraft = false;
      sendNotice = t("compose.draftDeleteFailed", { error: errorText(error) });
    } finally {
      deletingDraft = false;
    }
  }

  /**
   * Отправка через SMTP. Автоповтора нет: при неопределённом результате
   * (обрыв после DATA) письмо остаётся в редакторе и повторяется только вручную.
   * Черновик удаляется backend'ом только при подтверждённом результате `sent`.
   */
  async function attemptSend(event: SubmitEvent) {
    event.preventDefault();
    if (!canAttemptSend(sendState.kind)) return;
    commitAll();
    attemptedSend = true;
    sendState = { kind: "idle" };
    const message = toOutgoingMessage(draft, fromAddress);
    const current = composeValidationErrors(message);
    if (current.from || current.to) {
      sendNotice = t("compose.sendNotReady");
      return;
    }
    if (!hasBodyContent(message)) {
      sendNotice = t("compose.sendEmptyBody");
      return;
    }
    if (!selectedAccount || !accountCanSend(selectedAccount)) {
      sendNotice =
        selectedAccount?.backend === "gmail_rest"
          ? t("compose.gmailScopeMissing", { email: selectedAccount.email })
          : t("compose.smtpMissing", { email: selectedAccount?.email ?? "" });
      return;
    }
    sendNotice = null;
    // Перед отправкой фиксируем последнее состояние черновика.
    syncSnapshotNow();
    sendState = { kind: "sending" };
    clearSyncTimer();
    if (serverSyncTask) await serverSyncTask;
    const flushed = await autosave.flush();
    if (!flushed.ok) {
      sendState = {
        kind: "error",
        text: t("compose.draftSaveFailed", { error: flushed.error ?? t("common.unknownError") }),
      };
      return;
    }
    clearSyncTimer();
    const sendDraftId = currentDraftId;
    try {
      const report = await sendMessage(
        toOutgoingInput(message, selectedAccount.id),
        sendDraftId,
      );
      if (report.kind === "sent") {
        clearSyncTimer();
        autosave.cancel();
        currentDraftId = null;
        attachments = [];
        ondraftchange?.(null);
        let cleanupPending = false;
        if (sendDraftId && selectedAccount.backend !== "gmail_rest") {
          try {
            const remaining = await getDraft(sendDraftId);
            cleanupPending = remaining.sendState === "sent_pending_cleanup" || remaining.sendState === "sending";
          } catch (error) {
            // Only an explicit not-found proves that cleanup removed the row.
            cleanupPending = !(
              typeof error === "object" && error !== null &&
              "code" in error && error.code === "not_found"
            );
          }
        }
        sendState = { kind: "sent", copy: report.copy, cleanupPending };
      } else {
        sendState = { kind: "indeterminate", detail: report.detail };
      }
    } catch (error) {
      sendState = { kind: "error", text: errorText(error) };
      if (sendDraftId) await refreshCurrentRevisionIfUnchanged(sendDraftId).catch(() => undefined);
    }
  }

  function onWindowKeydown(event: KeyboardEvent) {
    if (event.key === "Escape") {
      event.preventDefault();
      if (confirmCloseError) confirmCloseError = false;
      else if (confirmDeleteDraft) confirmDeleteDraft = false;
      else void requestClose();
    }
  }

  $effect(() => {
    if (!ready || loadError !== null) return;
    if (sending || sendState.kind === "sent" || sendState.kind === "indeterminate") return;
    syncSnapshotNow();
  });

  onMount(() => {
    const previous = document.activeElement as HTMLElement | null;
    if (draftId !== null) {
      void (async () => {
        try {
          const view = await getDraft(draftId);
          currentRevision = view.contentRevision;
          draft = draftFromDraftView(view);
          currentDraftId = view.id;
          showCc = view.cc.length > 0;
          showBcc = view.bcc.length > 0;
          lastScheduled = JSON.stringify({
            accountId: view.accountId,
            content: draftToContentInput(draft),
          });
          try {
            attachments = await listDraftAttachments(view.id);
          } catch (error) {
            attachError = t("compose.attachFailed", { error: errorText(error) });
          }
        } catch (error) {
          loadError = errorText(error);
        } finally {
          ready = true;
        }
      })();
    }
    if (accounts.length > 1) {
      dialog?.querySelector<HTMLSelectElement>(".from-select")?.focus();
    } else {
      toInputEl?.focus();
    }
    return () => {
      clearSyncTimer();
      previous?.focus?.();
    };
  });
</script>

<svelte:window onkeydown={onWindowKeydown} />

<div class="backdrop">
  <div
    class="panel"
    role="dialog"
    aria-modal="true"
    aria-labelledby="compose-title"
    bind:this={dialog}
  >
    <header class="head">
      <div class="head-text">
        <h2 id="compose-title">{t("compose.title")}</h2>
        <p class="subtitle">{t("compose.subtitle")}</p>
      </div>
      <button
        type="button"
        class="ghost close"
        aria-label={t("compose.closeAria")}
        onclick={requestClose}
      >
        {t("compose.close")}
      </button>
    </header>

    <form class="form" onsubmit={attemptSend} novalidate>
      <div class="rows" inert={sendState.kind === "indeterminate"}>
        <div class="row">
          <label class="label" for="compose-from">{t("compose.from")}</label>
          <div class="control">
            {#if accounts.length > 1}
              <select
                id="compose-from"
                class="from-select"
                aria-label={t("compose.fromAria")}
                bind:value={draft.accountId}
                disabled={confirmCloseError || deletingDraft}
              >
                {#each accounts as account (account.id)}
                  <option value={account.id}>
                    {account.displayName
                      ? `${account.displayName} <${account.email}>`
                      : account.email}
                  </option>
                {/each}
              </select>
            {:else if selectedAccount}
              <span class="from-fixed">
                {selectedAccount.displayName
                  ? `${selectedAccount.displayName} <${selectedAccount.email}>`
                  : selectedAccount.email}
              </span>
            {:else}
              <span class="note error" role="status">{t("compose.noAccounts")}</span>
            {/if}
            {#if attemptedSend && validation.from}
              <p class="error" role="alert">{t("compose.fromRequired")}</p>
            {/if}
          </div>
        </div>

        <div class="row">
          <label class="label" for="compose-to">{t("compose.to")}</label>
          <div class="control">
            <div
              class="recipients"
              class:invalid={fieldErrors.to !== null || (attemptedSend && validation.to)}
              role="group"
              aria-label={t("compose.to")}
            >
              {#each draft.to as address, index (address.email)}
                <span class="tag">
                  <span class="tag-text">{formatAddress(address)}</span>
                  <button
                    type="button"
                    class="tag-remove"
                    aria-label={t("compose.removeRecipient", {
                      address: formatAddress(address),
                    })}
                    onclick={() => removeRecipient(draft, "to", index)}
                  >
                    <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
                      <path
                        d="M2 2 L8 8 M8 2 L2 8"
                        stroke="currentColor"
                        stroke-width="1.5"
                        stroke-linecap="round"
                      />
                    </svg>
                  </button>
                </span>
              {/each}
              <input
                id="compose-to"
                class="recipient-input"
                type="text"
                inputmode="email"
                autocomplete="off"
                spellcheck="false"
                placeholder={t("compose.recipientsPlaceholder")}
                bind:value={inputs.to}
                bind:this={toInputEl}
                aria-invalid={Boolean(fieldErrors.to !== null || (attemptedSend && validation.to))}
                aria-describedby="compose-to-hint compose-to-error"
                onkeydown={(event) => onRecipientKeydown(event, "to")}
                oninput={() => onRecipientInput("to")}
                onblur={() => commitField("to")}
              />
            </div>
            <p id="compose-to-hint" class="hint">{t("compose.recipientsHint")}</p>
            {#if fieldErrors.to}
              <p id="compose-to-error" class="error" role="alert">{fieldErrors.to}</p>
            {:else if attemptedSend && validation.to === "empty"}
              <p id="compose-to-error" class="error" role="alert">
                {t("compose.toRequired")}
              </p>
            {/if}
          </div>
        </div>

        {#if ccVisible}
          <div class="row">
            <label class="label" for="compose-cc">{t("compose.cc")}</label>
            <div class="control">
              <div
                class="recipients"
                class:invalid={fieldErrors.cc !== null || (attemptedSend && validation.cc)}
                role="group"
                aria-label={t("compose.cc")}
              >
                {#each draft.cc as address, index (address.email)}
                  <span class="tag">
                    <span class="tag-text">{formatAddress(address)}</span>
                    <button
                      type="button"
                      class="tag-remove"
                      aria-label={t("compose.removeRecipient", {
                        address: formatAddress(address),
                      })}
                      onclick={() => removeRecipient(draft, "cc", index)}
                    >
                      <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
                        <path
                          d="M2 2 L8 8 M8 2 L2 8"
                          stroke="currentColor"
                          stroke-width="1.5"
                          stroke-linecap="round"
                        />
                      </svg>
                    </button>
                  </span>
                {/each}
                <input
                  id="compose-cc"
                  class="recipient-input"
                  data-recipient="cc"
                  type="text"
                  inputmode="email"
                  autocomplete="off"
                  spellcheck="false"
                  placeholder={t("compose.recipientsPlaceholder")}
                  bind:value={inputs.cc}
                  aria-invalid={Boolean(fieldErrors.cc !== null || (attemptedSend && validation.cc))}
                  aria-describedby="compose-cc-error"
                  onkeydown={(event) => onRecipientKeydown(event, "cc")}
                  oninput={() => onRecipientInput("cc")}
                  onblur={() => commitField("cc")}
                />
              </div>
              {#if fieldErrors.cc}
                <p id="compose-cc-error" class="error" role="alert">{fieldErrors.cc}</p>
              {/if}
            </div>
          </div>
        {/if}

        {#if bccVisible}
          <div class="row">
            <label class="label" for="compose-bcc">{t("compose.bcc")}</label>
            <div class="control">
              <div
                class="recipients"
                class:invalid={fieldErrors.bcc !== null || (attemptedSend && validation.bcc)}
                role="group"
                aria-label={t("compose.bcc")}
              >
                {#each draft.bcc as address, index (address.email)}
                  <span class="tag">
                    <span class="tag-text">{formatAddress(address)}</span>
                    <button
                      type="button"
                      class="tag-remove"
                      aria-label={t("compose.removeRecipient", {
                        address: formatAddress(address),
                      })}
                      onclick={() => removeRecipient(draft, "bcc", index)}
                    >
                      <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
                        <path
                          d="M2 2 L8 8 M8 2 L2 8"
                          stroke="currentColor"
                          stroke-width="1.5"
                          stroke-linecap="round"
                        />
                      </svg>
                    </button>
                  </span>
                {/each}
                <input
                  id="compose-bcc"
                  class="recipient-input"
                  data-recipient="bcc"
                  type="text"
                  inputmode="email"
                  autocomplete="off"
                  spellcheck="false"
                  placeholder={t("compose.recipientsPlaceholder")}
                  bind:value={inputs.bcc}
                  aria-invalid={Boolean(fieldErrors.bcc !== null || (attemptedSend && validation.bcc))}
                  aria-describedby="compose-bcc-error"
                  onkeydown={(event) => onRecipientKeydown(event, "bcc")}
                  oninput={() => onRecipientInput("bcc")}
                  onblur={() => commitField("bcc")}
                />
              </div>
              {#if fieldErrors.bcc}
                <p id="compose-bcc-error" class="error" role="alert">{fieldErrors.bcc}</p>
              {/if}
            </div>
          </div>
        {/if}

        <div class="cc-links">
          {#if !ccVisible}
            <button type="button" class="link" onclick={() => addAndFocus("cc")}>
              {t("compose.showCc")}
            </button>
          {/if}
          {#if !bccVisible}
            <button type="button" class="link" onclick={() => addAndFocus("bcc")}>
              {t("compose.showBcc")}
            </button>
          {/if}
        </div>

        <div class="row">
          <label class="label" for="compose-subject">{t("compose.subject")}</label>
          <div class="control">
            <input
              id="compose-subject"
              class="text-input"
              type="text"
              autocomplete="off"
              placeholder={t("compose.subjectPlaceholder")}
              bind:value={draft.subject}
            />
          </div>
        </div>

        <div class="row body-row">
          <span class="label">{t("compose.body")}</span>
          <div class="control">
            <BodyEditor
              bind:text={draft.body}
              bind:html={draft.bodyHtml}
              bind:format={draft.bodyFormat}
              subject={draft.subject}
              disabled={confirmCloseError || deletingDraft}
            />
          </div>
        </div>

        <div class="row attachments-row">
          <span class="label">{t("compose.attachments")}</span>
          <div class="control">
            <div class="attach-bar">
              <button
                type="button"
                class="ghost"
                disabled={attachmentsLocked}
                aria-busy={attaching}
                onclick={() => void openAttachmentPicker()}
              >
                {attaching ? t("compose.attaching") : t("compose.attachFile")}
              </button>
              {#if attachments.length > 0}
                <span class="attach-total">
                  {t("compose.attachmentsTotal", { size: formatByteSize(attachmentsTotal) })}
                </span>
              {/if}
            </div>
            {#if attachError}
              <p class="error attach-error" role="alert">{attachError}</p>
            {/if}
            {#if attachments.length > 0}
              <ul class="attach-list" aria-label={t("compose.attachments")}>
                {#each attachments as item (item.id)}
                  <li class="attach-item">
                    <span class="attach-name" title={item.fileName}>{item.fileName}</span>
                    <span class="attach-meta">
                      {attachmentTypeLabel(item.fileName, item.mimeType)} · {formatByteSize(item.size)}
                    </span>
                    <button
                      type="button"
                      class="attach-remove"
                      aria-label={t("compose.removeAttachment", { name: item.fileName })}
                      disabled={attachmentsLocked || removingAttachmentId === item.id}
                      onclick={() => void removeAttachment(item.id)}
                    >
                      ×
                    </button>
                  </li>
                {/each}
              </ul>
            {/if}
          </div>
        </div>
      </div>

      {#if sendNotice}
        <p class="send-notice" role="status">{sendNotice}</p>
      {/if}

      {#if sendState.kind === "sent"}
        <div class="send-outcome ok" role="status">
          <p>{t("compose.sent")}</p>
          <p class="send-detail">
            {sendState.copy.kind === "saved"
              ? t("compose.sentCopySaved")
              : sendState.copy.kind === "noSentFolder"
                ? t("compose.sentCopyNoFolder")
                : t("compose.sentCopyFailed", { reason: sendState.copy.reason })}
          </p>
          {#if sendState.cleanupPending}
            <p class="send-detail">{t("compose.draftCleanupPending")}</p>
          {/if}
          <div class="send-outcome-actions">
            <button type="button" class="primary" onclick={onclose}>
              {t("compose.sentClose")}
            </button>
          </div>
        </div>
      {:else if sendState.kind === "indeterminate"}
        <div class="send-outcome warn" role="alert">
          <p>{t("compose.indeterminateTitle")}</p>
          <p class="send-detail">{t("compose.indeterminate")}</p>
          <p class="send-detail">{sendState.detail}</p>
          <div class="send-outcome-actions">
            <button type="button" class="ghost" onclick={onclose}>
              {t("compose.indeterminateAcknowledged")}
            </button>
          </div>
        </div>
      {:else if sendState.kind === "error"}
        <p class="send-notice" role="alert">{sendState.text}</p>
      {/if}

      {#if loadError}
        <p class="send-notice" role="alert">{t("compose.draftLoadFailed", { error: loadError })}</p>
      {/if}

      {#if confirmCloseError}
        <div class="confirm" role="alertdialog" aria-label={t("compose.saveFailedClose")}>
          <p class="confirm-text">
            {t("compose.saveFailedCloseDetail", { error: saveError ?? t("common.unknownError") })}
          </p>
          <div class="confirm-actions">
            <button type="button" class="ghost" onclick={keepEditing}>
              {t("compose.keepEditing")}
            </button>
            <button type="button" class="danger" onclick={forceClose}>
              {t("compose.closeWithoutSaving")}
            </button>
          </div>
        </div>
      {/if}

      {#if confirmDeleteDraft}
        <div class="confirm" role="alertdialog" aria-label={t("compose.deleteDraftConfirm")}>
          <p class="confirm-text">{t("compose.deleteDraftConfirm")}</p>
          <div class="confirm-actions">
            <button type="button" class="ghost" onclick={keepEditing} disabled={deletingDraft}>
              {t("compose.keepEditing")}
            </button>
            <button
              type="button"
              class="danger"
              onclick={() => void removeDraft()}
              disabled={deletingDraft}
            >
              {deletingDraft ? t("compose.deletingDraft") : t("compose.deleteDraft")}
            </button>
          </div>
        </div>
      {/if}

      <div class="draft-status">
        {#if saveStatus === "dirty" || saveStatus === "saving"}
          <span class="save-status" role="status" aria-live="polite">{t("compose.saving")}</span>
        {:else if saveStatus === "saved"}
          <span class="save-status saved" role="status" aria-live="polite">{t("compose.saved")}</span>
        {:else if saveStatus === "error"}
          <span class="save-status error" role="alert">
            {t("compose.saveError", { error: saveError ?? t("common.unknownError") })}
          </span>
        {/if}
        {#if syncError && sendState.kind !== "sent"}
          <span class="save-status sync-note" role="status">
            {t("compose.draftLocalOnly", { reason: syncError })}
          </span>
        {/if}
      </div>

      <footer class="foot">
        <div class="foot-left">
          <button type="button" class="ghost" onclick={requestClose}>
            {t("compose.close")}
          </button>
          {#if currentDraftId !== null && !sending && sendState.kind !== "sent" && sendState.kind !== "indeterminate"}
            <button
              type="button"
              class="ghost danger-text"
              onclick={() => (confirmDeleteDraft = true)}
              disabled={deletingDraft}
            >
              {t("compose.deleteDraft")}
            </button>
          {/if}
        </div>
        <button
          type="submit"
          class="primary"
          title={t("compose.sendTitle")}
          disabled={
            confirmCloseError ||
            confirmDeleteDraft ||
            deletingDraft ||
            loadError !== null ||
            !canAttemptSend(sendState.kind)
          }
        >
          {sending ? t("compose.sending") : t("compose.send")}
        </button>
      </footer>
    </form>
  </div>
</div>

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    z-index: 40;
    display: grid;
    place-items: center;
    padding: 16px;
    background: rgba(5, 8, 12, 0.62);
  }

  .panel {
    display: flex;
    flex-direction: column;
    width: min(760px, 100%);
    max-height: 100%;
    border: 1px solid var(--border);
    border-radius: 12px;
    background: var(--bg-panel);
    box-shadow: 0 18px 48px rgba(0, 0, 0, 0.45);
    overflow: hidden;
  }

  .head {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: 12px;
    padding: 14px 16px;
    border-bottom: 1px solid var(--border);
  }

  .head-text {
    min-width: 0;
  }

  .head h2 {
    margin: 0;
    font-size: 16px;
    font-weight: 600;
  }

  .subtitle {
    margin: 4px 0 0;
    color: var(--text-dim);
    font-size: 12px;
  }

  .form {
    display: flex;
    flex-direction: column;
    min-height: 0;
  }

  .rows {
    display: flex;
    flex-direction: column;
    gap: 12px;
    padding: 14px 16px;
    overflow-y: auto;
    min-height: 0;
  }

  .row {
    display: grid;
    grid-template-columns: 96px minmax(0, 1fr);
    gap: 10px;
    align-items: start;
  }

  .label {
    padding-top: 8px;
    color: var(--text-muted);
    font-size: 12.5px;
  }

  .control {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
  }

  .from-select,
  .text-input,
  .recipients {
    width: 100%;
    min-width: 0;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--bg-elevated);
    color: var(--text);
    font: inherit;
    font-size: 13.5px;
  }

  .from-select,
  .text-input {
    min-height: 36px;
    padding: 6px 10px;
  }

  .from-fixed {
    padding: 8px 2px;
    font-size: 13.5px;
    color: var(--text);
    overflow-wrap: anywhere;
  }

  .recipients {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    padding: 5px 8px;
    min-height: 36px;
  }

  .recipients:focus-within,
  .from-select:focus-visible,
  .text-input:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 1px;
  }

  .recipients.invalid {
    border-color: var(--danger);
  }

  .tag {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    max-width: 100%;
    padding: 2px 4px 2px 8px;
    border-radius: 999px;
    background: var(--accent-soft);
    color: var(--text);
    font-size: 12.5px;
  }

  .tag-text {
    min-width: 0;
    overflow-wrap: anywhere;
  }

  .tag-remove {
    display: grid;
    place-items: center;
    width: 22px;
    height: 22px;
    flex: none;
    border-radius: 50%;
    color: var(--text-muted);
  }

  .tag-remove:hover {
    background: var(--bg-active);
    color: var(--text);
  }

  .tag-remove:active {
    background: var(--accent-soft);
  }

  .recipient-input {
    flex: 1 1 140px;
    min-width: 100px;
    min-height: 24px;
    padding: 2px 4px;
    border: none;
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: 13.5px;
  }

  .recipient-input:focus-visible {
    outline: none;
  }

  .recipient-input::placeholder,
  .text-input::placeholder {
    color: var(--text-dim);
  }

  .hint {
    margin: 0;
    color: var(--text-dim);
    font-size: 11.5px;
  }

  .error {
    margin: 0;
    color: var(--danger);
    font-size: 12px;
    overflow-wrap: anywhere;
  }

  .note.error {
    color: var(--danger);
  }

  .cc-links {
    display: flex;
    flex-wrap: wrap;
    gap: 12px;
    padding-left: 106px;
  }

  .link {
    color: var(--accent);
    font-size: 12.5px;
    border-radius: 4px;
    padding: 2px 0;
  }

  .link:hover {
    text-decoration: underline;
  }

  .send-notice {
    margin: 0;
    padding: 8px 16px;
    border-top: 1px solid var(--border);
    color: var(--text-muted);
    font-size: 12.5px;
    overflow-wrap: anywhere;
  }

  .send-outcome {
    margin: 0;
    padding: 12px 16px;
    border-top: 1px solid var(--border);
    background: var(--bg-elevated);
  }

  .send-outcome.ok {
    border-top-color: var(--accent);
  }

  .send-outcome p {
    margin: 0 0 4px;
  }

  .send-detail {
    color: var(--text-muted);
    font-size: 12.5px;
    overflow-wrap: anywhere;
  }

  .send-outcome-actions {
    display: flex;
    justify-content: flex-end;
    margin-top: 8px;
  }

  .confirm {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding: 10px 16px;
    border-top: 1px solid var(--border);
    background: var(--accent-soft);
  }

  .confirm-text {
    margin: 0;
    font-size: 12.5px;
    overflow-wrap: anywhere;
  }

  .confirm-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }

  .foot {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
    padding: 12px 16px;
    border-top: 1px solid var(--border);
  }

  .ghost,
  .primary,
  .danger {
    min-height: 32px;
    padding: 6px 14px;
    border-radius: var(--radius);
    border: 1px solid var(--border);
    font-size: 12.5px;
    transition: background-color 120ms ease-out;
  }

  .ghost {
    background: var(--bg-elevated);
  }

  .ghost:hover:not(:disabled) {
    background: var(--bg-hover);
  }

  .ghost:active:not(:disabled) {
    background: var(--bg-active);
  }

  .primary {
    border-color: var(--accent);
    background: var(--accent);
    color: #0b0e14;
    font-weight: 600;
  }

  .primary:hover:not(:disabled) {
    filter: brightness(1.08);
  }

  .primary:active:not(:disabled) {
    filter: brightness(0.94);
  }

  .danger {
    border-color: var(--danger);
    color: var(--danger);
    background: transparent;
  }

  .danger:hover:not(:disabled) {
    background: rgba(255, 122, 122, 0.12);
  }

  .ghost:disabled,
  .primary:disabled,
  .danger:disabled,
  .from-select:disabled {
    opacity: 0.65;
    cursor: default;
  }

  @media (max-width: 560px) {
    .row {
      grid-template-columns: minmax(0, 1fr);
      gap: 4px;
    }

    .label {
      padding-top: 0;
    }

    .cc-links {
      padding-left: 0;
    }
  }

  @media (prefers-reduced-motion: reduce) {
    .ghost,
    .primary,
    .danger {
      transition: none;
    }
  }

  .attachments-row {
    align-items: start;
  }

  .attach-bar {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-wrap: wrap;
  }

  .attach-total {
    color: var(--muted, #8b929c);
    font-size: 12.5px;
    white-space: nowrap;
  }

  .attach-error {
    margin: 6px 0 0;
  }

  .attach-list {
    list-style: none;
    margin: 8px 0 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
    max-height: 168px;
    overflow-y: auto;
    border: 1px solid var(--border, rgba(255, 255, 255, 0.1));
    border-radius: 8px;
    padding: 4px;
  }

  .attach-item {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto auto;
    align-items: center;
    gap: 8px;
    padding: 4px 6px;
    border-radius: 6px;
    font-size: 12.5px;
  }

  .attach-name {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    min-width: 0;
  }

  .attach-meta {
    color: var(--muted, #8b929c);
    white-space: nowrap;
  }

  .attach-remove {
    border: 0;
    background: transparent;
    color: var(--muted, #8b929c);
    font-size: 16px;
    line-height: 1;
    width: 26px;
    height: 26px;
    border-radius: 6px;
    cursor: pointer;
  }

  .attach-remove:hover:not(:disabled) {
    color: var(--text, #e6e8eb);
    background: rgba(255, 255, 255, 0.06);
  }

  .attach-remove:focus-visible {
    outline: 2px solid var(--accent, #7aa2ff);
    outline-offset: 1px;
  }

  .attach-remove:disabled {
    opacity: 0.5;
    cursor: default;
  }

  @media (max-width: 560px) {
    .attach-item {
      grid-template-columns: minmax(0, 1fr) auto;
    }

    .attach-meta {
      grid-column: 1;
      grid-row: 2;
    }

    .attach-remove {
      grid-column: 2;
      grid-row: 1 / span 2;
    }
  }

  .foot-left {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }

  .danger-text {
    color: var(--color-danger, #b42318);
  }

  .draft-status {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-height: 18px;
    font-size: 12px;
    color: var(--color-text-muted, #5b6470);
  }

  .save-status.error {
    color: var(--color-danger, #b42318);
  }

  .save-status.saved {
    color: var(--color-text-muted, #5b6470);
  }

  .save-status.sync-note {
    opacity: 0.85;
  }
</style>
