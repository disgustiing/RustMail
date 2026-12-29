<script lang="ts">
  import { formatShortDate } from "../format";
  import { t } from "../i18n";
  import type { DraftView } from "../types";

  let {
    drafts,
    loading = false,
    error = null,
    deletingId = null,
    onopen,
    ondelete,
    onresolve,
    onrecover,
    onresolveappend,
    onresolvedelete,
  }: {
    drafts: DraftView[];
    loading?: boolean;
    error?: string | null;
    deletingId?: string | null;
    onopen: (draftId: string) => void;
    ondelete: (draftId: string) => void;
    onresolve: (draftId: string, confirmedSent: boolean) => void;
    onrecover: (draftId: string) => void;
    onresolveappend: (draftId: string) => void;
    onresolvedelete: (draftId: string) => void;
  } = $props();

  function recipientLine(draft: DraftView): string {
    const first = draft.to.find((address) => address.email.trim() !== "");
    if (!first) return t("drafts.noRecipient");
    const name = first.name?.trim();
    return name ? `${name} <${first.email}>` : first.email;
  }

  function subjectLine(draft: DraftView): string {
    const subject = draft.subject.trim();
    return subject === "" ? t("drafts.noSubject") : subject;
  }

  function snippet(draft: DraftView): string {
    const source = draft.bodyFormat === "html" ? draft.bodyHtml ?? draft.body : draft.body;
    const text = source
      .replace(/<style[\s\S]*?<\/style>/gi, " ")
      .replace(/<script[\s\S]*?<\/script>/gi, " ")
      .replace(/<[^>]+>/g, " ")
      .replace(/&nbsp;/gi, " ")
      .replace(/\s+/g, " ")
      .trim();
    if (text === "") return t("drafts.noBody");
    return text.length > 120 ? `${text.slice(0, 120)}…` : text;
  }
</script>

<section class="draft-list" aria-label={t("drafts.aria")}>
  {#if error}
    <p class="draft-error" role="alert">{error}</p>
  {/if}
  {#if loading}
    <p class="draft-note" role="status" aria-busy="true">{t("compose.saving")}</p>
  {:else if drafts.length === 0}
    <p class="draft-note">{t("drafts.empty")}</p>
  {:else}
    <ul class="draft-items">
      {#each drafts as draft (draft.id)}
        <li class="draft-item">
          <button
            type="button"
            class="draft-open"
            aria-label={t("drafts.openAria", { subject: subjectLine(draft) })}
            disabled={draft.sendState !== "active"}
            onclick={() => onopen(draft.id)}
          >
            <span class="draft-row">
              <span class="draft-recipient">{recipientLine(draft)}</span>
              <span class="draft-date">{formatShortDate(new Date(draft.updatedAt * 1000))}</span>
            </span>
            <span class="draft-subject">{subjectLine(draft)}</span>
            <span class="draft-snippet">{snippet(draft)}</span>
            {#if !draft.syncedToServer}
              <span class="draft-sync">{t("drafts.localOnly")}</span>
            {/if}
            {#if draft.sendState !== "active"}
              <span class="draft-sync" role="status">
                {draft.sendState === "sent_pending_cleanup"
                  ? t("drafts.cleanupPending")
                  : draft.sendState === "syncing"
                    ? t("drafts.syncInterrupted")
                    : draft.sendState === "deleting"
                      ? t("drafts.cleanupInterrupted")
                    : t("drafts.deliveryUncertain")}
              </span>
            {/if}
          </button>
          {#if draft.sendState === "sending" || draft.sendState === "indeterminate"}
            <button type="button" class="draft-delete" disabled={deletingId !== null} onclick={() => onresolve(draft.id, true)}>{t("drafts.confirmSent")}</button>
            <button type="button" class="draft-delete" disabled={deletingId !== null} onclick={() => onresolve(draft.id, false)}>{t("drafts.confirmNotSent")}</button>
          {/if}
          {#if draft.sendState === "syncing" && draft.recoveryRequired}
            <button type="button" class="draft-delete" disabled={deletingId !== null} onclick={() => onrecover(draft.id)}>{t("drafts.verifyServerCopy")}</button>
            <button type="button" class="draft-delete" disabled={deletingId !== null} onclick={() => onresolveappend(draft.id)}>{t("drafts.confirmNoServerCopy")}</button>
          {/if}
          {#if draft.sendState === "deleting"}
            <button type="button" class="draft-delete" disabled={deletingId !== null} onclick={() => onresolvedelete(draft.id)}>{t("drafts.confirmServerCopyGone")}</button>
          {/if}
          <button
            type="button"
            class="draft-delete"
            aria-label={t("drafts.deleteAria", { subject: subjectLine(draft) })}
            disabled={deletingId !== null || draft.sendState === "sending" || draft.sendState === "indeterminate" || draft.sendState === "syncing"}
            onclick={() => ondelete(draft.id)}
          >
            {deletingId === draft.id ? t("drafts.deleting") : draft.sendState === "sent_pending_cleanup" || draft.sendState === "deleting" ? t("drafts.retryCleanup") : t("drafts.delete")}
          </button>
        </li>
      {/each}
    </ul>
  {/if}
</section>

<style>
  .draft-list {
    padding: 8px;
    overflow-y: auto;
    flex: 1;
    min-height: 0;
  }

  .draft-items {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .draft-item {
    display: flex;
    align-items: stretch;
    gap: 6px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--bg-elevated);
  }

  .draft-open {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 3px;
    padding: 8px 10px;
    border: 0;
    background: transparent;
    color: var(--text);
    text-align: left;
    cursor: pointer;
  }

  .draft-open:hover {
    background: var(--bg-hover);
  }

  .draft-open:focus-visible,
  .draft-delete:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: -2px;
  }

  .draft-row {
    display: flex;
    justify-content: space-between;
    gap: 8px;
    font-size: 12.5px;
  }

  .draft-recipient {
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .draft-date {
    color: var(--text-dim);
    flex-shrink: 0;
  }

  .draft-subject {
    font-size: 12.5px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .draft-snippet {
    font-size: 12px;
    color: var(--text-dim);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .draft-sync {
    font-size: 11px;
    color: var(--text-dim);
  }

  .draft-delete {
    flex-shrink: 0;
    align-self: center;
    margin-right: 8px;
    min-height: 28px;
    padding: 4px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: transparent;
    color: var(--danger);
    font-size: 12px;
    cursor: pointer;
  }

  .draft-delete:hover:not(:disabled) {
    background: var(--bg-hover);
  }

  .draft-delete:disabled {
    opacity: 0.6;
    cursor: default;
  }

  .draft-note,
  .draft-error {
    margin: 8px;
    font-size: 12.5px;
    color: var(--text-dim);
  }

  .draft-error {
    color: var(--danger);
  }
</style>
