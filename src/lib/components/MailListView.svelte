<script lang="ts">
  import type { MessageView } from "../types";
  import { formatAddress, formatListTime } from "../format";
  import { t } from "../i18n";
  import { MESSAGE_SORTS, type MessageSort } from "../messageSort";
  import { MESSAGE_FILTERS, type MessageFilter } from "../messageFilter";

  let {
    messages,
    selectedId,
    folderName,
    selectedIds = new Set<number>(),
    allInFolder = false,
    sort = "newest",
    filter = "all",
    hasMore = false,
    loadingMore = false,
    onselect,
    onsortchange,
    onfilterchange,
    onloadmore,
    ontoggle,
    ontoggleall,
  }: {
    messages: MessageView[];
    selectedId: number | null;
    folderName: string;
    selectedIds?: ReadonlySet<number>;
    allInFolder?: boolean;
    sort?: MessageSort;
    filter?: MessageFilter;
    hasMore?: boolean;
    loadingMore?: boolean;
    onselect: (id: number) => void;
    onsortchange?: (sort: MessageSort) => void;
    onfilterchange?: (filter: MessageFilter) => void;
    onloadmore?: () => void;
    ontoggle?: (id: number, checked: boolean) => void;
    ontoggleall?: (checked: boolean) => void;
  } = $props();

  let listEl: HTMLUListElement | undefined = $state();

  // При смене папки, сортировки или фильтра список начинается с первой страницы.
  $effect(() => {
    void folderName;
    void sort;
    void filter;
    if (listEl) listEl.scrollTop = 0;
  });

  function handleScroll() {
    if (!listEl || !hasMore || loadingMore || !onloadmore) return;
    const remaining = listEl.scrollHeight - listEl.scrollTop - listEl.clientHeight;
    if (remaining <= 240) onloadmore();
  }

  const isRowSelected = (id: number) => allInFolder || selectedIds.has(id);
  const allSelected = $derived(
    allInFolder || (messages.length > 0 && messages.every((m) => selectedIds.has(m.id))),
  );
  const someSelected = $derived(
    !allSelected && messages.some((m) => selectedIds.has(m.id)),
  );
</script>

<div class="list" aria-label={t("list.aria")}>
  <div class="list-header">
    <button class="header-title" type="button" title={folderName}>{folderName}</button>
    {#if ontoggleall && messages.length > 0}
      <label class="select-all" title={t("bulk.selectAll")}>
        <input
          type="checkbox"
          checked={allSelected}
          indeterminate={someSelected}
          aria-label={t("bulk.selectAllAria")}
          onchange={(event) => ontoggleall(event.currentTarget.checked)}
        />
        <span>{t("bulk.selectAll")}</span>
      </label>
    {/if}
  </div>

  {#if onsortchange}
    <div class="sort-bar">
      <label class="sort-label" for="message-sort">{t("sort.label")}</label>
      <select
        id="message-sort"
        class="sort-select"
        value={sort}
        onchange={(event) => onsortchange(event.currentTarget.value as MessageSort)}
      >
        {#each MESSAGE_SORTS as option (option.id)}
          <option value={option.id}>{t(option.labelKey)}</option>
        {/each}
      </select>
      {#if onfilterchange}
        <label class="sort-label" for="message-filter">{t("filter.label")}</label>
        <select
          id="message-filter"
          class="sort-select filter-select"
          value={filter}
          onchange={(event) => onfilterchange(event.currentTarget.value as MessageFilter)}
        >
          {#each MESSAGE_FILTERS as option (option.id)}
            <option value={option.id}>{t(option.labelKey)}</option>
          {/each}
        </select>
      {/if}
    </div>
  {/if}

  {#if messages.length === 0}
    <p class="empty">{t("list.empty")}</p>
  {:else}
    <ul class="items" role="list" bind:this={listEl} onscroll={handleScroll}>
      {#each messages as message (message.id)}
        <li class="item-row" class:unread={message.is_unread} class:active={message.id === selectedId}>
          {#if ontoggle}
            <input
              type="checkbox"
              class="row-check"
              checked={isRowSelected(message.id)}
              aria-label={t("bulk.selectMessageAria")}
              onchange={(event) => ontoggle(message.id, event.currentTarget.checked)}
            />
          {/if}
          <button
            type="button"
            class="item"
            class:active={message.id === selectedId}
            aria-current={message.id === selectedId ? "true" : undefined}
            onclick={() => onselect(message.id)}
            title={message.subject || "(без темы)"}
          >
            <span class="row-top">
              <span class="from">{formatAddress(message.from)}</span>
              <time datetime={message.sent_at}>{formatListTime(message.sent_at)}</time>
            </span>
            <span class="subject">
              {#if message.is_unread}
                <span class="unread-dot" aria-label={t("list.unread")}></span>
              {/if}
              <span class="subject-text">{message.subject || "(без темы)"}</span>
              {#if message.has_attachments}
                <span class="clip" aria-hidden="true" title={t("list.hasAttachments")}>📎</span>
              {/if}
            </span>
            <span class="snippet">{message.snippet}</span>
          </button>
        </li>
      {/each}
    </ul>
    {#if hasMore && onloadmore}
      <div class="load-more">
        <button type="button" class="load-more-button" disabled={loadingMore} onclick={onloadmore}>
          {loadingMore ? t("list.loadingMore") : t("list.loadMore")}
        </button>
      </div>
    {/if}
  {/if}
</div>

<style>
  .list {
    height: 100%;
    min-height: 0;
    display: flex;
    flex-direction: column;
    border-right: 1px solid var(--border);
    background: var(--surface);
  }

  .list-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 10px 12px;
    border-bottom: 1px solid var(--border);
  }

  .sort-bar {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 12px;
    border-bottom: 1px solid var(--border);
  }

  .sort-label {
    font-size: 11.5px;
    color: var(--text-dim);
    white-space: nowrap;
  }

  .sort-select {
    flex: 1 1 0;
    min-width: 0;
    height: 28px;
    padding: 0 6px;
    font: inherit;
    font-size: 12px;
    color: var(--text);
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 6px;
    cursor: pointer;
  }

  .sort-select:hover {
    border-color: var(--text-dim);
  }

  .sort-select:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 1px;
  }

  .load-more {
    display: flex;
    justify-content: center;
    padding: 8px 12px;
    border-top: 1px solid var(--border);
  }

  .load-more-button {
    min-height: 30px;
    padding: 0 14px;
    font: inherit;
    font-size: 12px;
    color: var(--text);
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: 6px;
    cursor: pointer;
  }

  .load-more-button:hover:not(:disabled) {
    border-color: var(--text-dim);
  }

  .load-more-button:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 1px;
  }

  .load-more-button:disabled {
    color: var(--text-dim);
    cursor: default;
  }

  @media (max-width: 640px) {
    .sort-select,
    .load-more-button {
      min-height: 44px;
    }
  }

  .header-title {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    text-align: left;
    font-weight: 600;
    font-size: 13.5px;
    background: none;
    border: none;
    color: var(--text);
    padding: 0;
    cursor: default;
  }

  .select-all {
    display: flex;
    align-items: center;
    gap: 4px;
    font-size: 12px;
    color: var(--text-dim);
    white-space: nowrap;
    cursor: pointer;
  }

  .empty {
    margin: 24px 16px;
    color: var(--text-dim);
    font-size: 13px;
  }

  .items {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    overflow-x: hidden;
    list-style: none;
    margin: 0;
    padding: 0;
  }

  .item-row {
    display: flex;
    align-items: stretch;
    border-bottom: 1px solid var(--border-soft, var(--border));
  }

  .item-row.active {
    background: var(--accent-soft);
    box-shadow: inset 3px 0 0 var(--accent);
  }

  .row-check {
    flex: none;
    margin: 12px 0 0 10px;
    cursor: pointer;
  }

  .item {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 3px;
    text-align: left;
    padding: 10px 12px;
    border: none;
    background: none;
    color: inherit;
    font: inherit;
    cursor: pointer;
  }

  .item:hover {
    background: color-mix(in srgb, var(--accent-soft) 40%, transparent);
  }

  .row-top {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: 8px;
  }

  .from {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 13.5px;
    color: var(--text-2, var(--text));
  }

  .unread .from {
    font-weight: 700;
    color: var(--text);
  }

  time {
    flex: none;
    font-size: 11.5px;
    color: var(--text-dim);
  }

  .subject {
    display: flex;
    align-items: center;
    gap: 5px;
    min-width: 0;
  }

  .unread-dot {
    flex: none;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--accent);
  }

  .subject-text {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 13.5px;
  }

  .unread .subject-text {
    font-weight: 600;
  }

  .clip {
    flex: none;
    font-size: 11.5px;
  }

  .snippet {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 12px;
    color: var(--text-dim);
  }
</style>
