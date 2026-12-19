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
  }: {
    drafts: DraftView[];
    loading?: boolean;
    error?: string | null;
    deletingId?: string | null;
    onopen: (draftId: string) => void;
    ondelete: (draftId: string) => void;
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
          </button>
          <button
            type="button"
            class="draft-delete"
            aria-label={t("drafts.deleteAria", { subject: subjectLine(draft) })}
            disabled={deletingId !== null}
            onclick={() => ondelete(draft.id)}
          >
            {deletingId === draft.id ? t("drafts.deleting") : t("drafts.delete")}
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
