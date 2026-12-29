<script lang="ts">
  const smtpTestProfile = import.meta.env.VITE_RUSTMAIL_SMTP_TEST_PROFILE === "1";
  const draftRecoveryProfile = import.meta.env.VITE_RUSTMAIL_DRAFT_RECOVERY_PROFILE === "1";
  import { onDestroy, onMount } from "svelte";
  import type { UnlistenFn } from "@tauri-apps/api/event";

  import {
    countMessages,
    getAppInfo,
    getAppSettings,
    listAccounts,
    listMessages,
    newsletterMessages as fetchNewsletterMessages,
    listDrafts,
    deleteDraft,
    recoverDraftSync,
    resolveDraftAppend,
    resolveDraftDelete,
    resolveDraftSend,
    markMailboxSeen,
    markMessageSeen,
    markMessagesSeen,
    markMessagesUnread,
    deleteForever,
    moveMailboxMessages,
    moveMessages,
    restoreFromTrash,
    onAccountSynced,
    onSyncProgress,
    syncAccount,
    syncMailbox,
  } from "./lib/api";
  import { t } from "./lib/i18n";
  import { handleAccountSynced } from "./lib/accountSynced";
  import {
    accountDisplayName,
    accountProviderKey,
    isStaleAccountResponse,
    resolveActiveAccountId,
    switchAccountId,
  } from "./lib/accountSwitch";
  import { DEFAULT_APP_SETTINGS, normalizeAppSettings } from "./lib/privacySettings";
  import type { AppSettings } from "./lib/types";
  import { buildFolderTree, folderLabel, visibleFolderRows } from "./lib/folderTree";
import { buildReplyDraft, type ComposeDraft, type ReplyMode } from "./lib/compose";
  import AccountManager from "./lib/components/AccountManager.svelte";
  import MailListView from "./lib/components/MailListView.svelte";
  import DraftListView from "./lib/components/DraftListView.svelte";
  import { bulkTarget, canSelectAllInFolder, selectionCount } from "./lib/selection";
  import {
    loadSortMap,
    saveSortForFolder,
    sortForFolder,
    type MessageSort,
  } from "./lib/messageSort";
  import {
    archiveActionState,
    deleteActionState,
    unarchiveActionState,
    viewerActionBusy,
  } from "./lib/archiveAction";
  import {
    isFilterChange,
    loadMessageFilter,
    saveMessageFilter,
    type MessageFilter,
  } from "./lib/messageFilter";
  import { appendPage, canLoadMore, isStaleResponse } from "./lib/messagePaging";
  import { selectionAfterListLoad } from "./lib/mailSelection";
  import MessageViewer from "./lib/components/MessageViewer.svelte";
  import Composer from "./lib/components/Composer.svelte";
  import {
    DEFAULT_COLUMNS,
    SIDEBAR_MAX,
    SIDEBAR_MIN,
    LIST_MIN,
    LIST_MAX,
    clampColumns,
    isDefaultColumns,
    loadColumns,
    resizeColumns,
    saveColumns,
    type ColumnKind,
    type ColumnWidths,
  } from "./lib/columnLayout";
  import type {
    AccountView,
    AppInfo,
    FolderSyncResult,
    MessageFailure,
    MessageView,
    RestoreResult,
    SyncProgress,
    DraftView,
    MessageBodyView,
  } from "./lib/types";

  type SyncMode = "idle" | "folder" | "account";
  type BulkKind =
    | "seen"
    | "unread"
    | "allSeen"
    | "archive"
    | "unarchive"
    | "spam"
    | "trash"
    | "restore"
    | "deleteForever";

  let accountsOpen = $state(false);
  /** Глобальные настройки приватности из SQLite (таблица `settings`). */
  let privacy = $state<AppSettings>({ ...DEFAULT_APP_SETTINGS });

  let accounts = $state<AccountView[]>([]);
  let activeAccountId = $state<string | null>(null);
  let accountMenuOpen = $state(false);
  let accountSwitchEl = $state<HTMLDivElement | null>(null);
  let connection = $state<AppInfo | null>(null);
  let loadError = $state<string | null>(null);
  let probeError = $state<string | null>(null);
  let probing = $state(false);
  let activeFolderId = $state<number | null>(null);
  let selectedId = $state<number | null>(null);
  let messages = $state<MessageView[]>([]);
  /** Просмотр всех писем одной рассылки (List-ID) или отправителя (fallback). */
  let newsletterView = $state<{
    mode: "list" | "sender";
    key: string;
    label: string;
    total: number;
  } | null>(null);
  let newsletterItems = $state<MessageView[]>([]);
  let newsletterLoading = $state(false);
  let newsletterError = $state<string | null>(null);
  let newsletterSeq = 0;
  let listLoading = $state(false);
  let listError = $state<string | null>(null);
  /** Курсор следующей страницы списка; null — загружены все письма папки. */
  let nextCursor = $state<string | null>(null);
  let loadingMore = $state(false);
  /** Номер запроса списка: ответы с устаревшим номером отбрасываются. */
  let listSeq = 0;
  /** Сортировка по папкам (сохраняется в localStorage). */
  let sortMap = $state<Record<string, MessageSort>>({});
  let storageRef: Storage | null = null;
  const activeSort = $derived(sortForFolder(sortMap, activeFolderId));
  let messageFilter = $state<MessageFilter>("all");

  let syncing = $state<SyncMode>("idle");
  let syncSeq = 0;
  let syncStatus = $state<string | null>(null);
  let syncError = $state<string | null>(null);
  let syncProgress = $state<SyncProgress | null>(null);
  let syncFailures = $state<FolderSyncResult[]>([]);
  let syncMessageFailures = $state<MessageFailure[]>([]);
  let syncFailedMessages = $state(0);
  let seenNotice = $state<string | null>(null);

  let selectedIds = $state<Set<number>>(new Set());
  /** Режим «выбраны все письма папки» (на сервере, не только загруженные в список). */
  let selectAllFolder = $state(false);
  let folderTotal = $state(0);
  let folderUnread = $state(0);
  let bulkBusy = $state<BulkKind | null>(null);
  let bulkNotice = $state<string | null>(null);
  let bulkError = $state<string | null>(null);
  let bulkErrors = $state<string[]>([]);
  let confirmTrash = $state(false);
  let confirmDeleteForever = $state(false);
  let composeOpen = $state(false);
  let bulkSeq = 0;

  let columns = $state<ColumnWidths>({ ...DEFAULT_COLUMNS });
  let viewportWidth = $state(1280);
  let collapsedFolders = $state<Set<string>>(new Set());
  let dragState: { kind: ColumnKind; startX: number; startColumns: ColumnWidths } | null =
    $state(null);

  let progressUnlisten: UnlistenFn | null = null;
  let accountSyncedUnlisten: UnlistenFn | null = null;
  let destroyed = false;
  const seenPending = new Set<number>();

  const activeAccount = $derived(
    accounts.find((account) => account.id === activeAccountId) ?? accounts[0] ?? null,
  );
  const isGmailAccount = $derived(activeAccount?.backend === "gmail_rest");
  const gmailWritable = $derived(
    isGmailAccount && activeAccount?.gmailPermission === "read_write",
  );
  const gmailReadOnly = $derived(isGmailAccount && !gmailWritable);
  const gmailPermissionMissing = $derived(
    isGmailAccount && activeAccount?.gmailPermission === "unknown",
  );
  /** Ответ создаёт черновик: доступен и при gmail.modify. */
  const canReply = $derived(
    activeAccount?.backend !== "gmail_rest" || activeAccount?.gmailPermission === "read_write",
  );
  const gmailDisabledReason = $derived(
    gmailPermissionMissing ? t("app.gmailReadRequired") : t("app.gmailReadOnly"),
  );
  const folders = $derived(activeAccount?.mailboxes ?? []);
  const activeFolder = $derived(
    folders.find((folder) => folder.id === activeFolderId) ?? folders[0] ?? null,
  );
  const folderTree = $derived(buildFolderTree(folders));
  const folderRows = $derived(visibleFolderRows(folderTree, collapsedFolders));
  const syncBusy = $derived(syncing !== "idle");
  const bulkActive = $derived(bulkBusy !== null);
  const inTrashFolder = $derived(activeFolder?.role === "trash");
  const columnsAreDefault = $derived(isDefaultColumns(columns));
  const hasArchiveFolder = $derived(folders.some((folder) => folder.role === "archive"));
  const hasInboxFolder = $derived(folders.some((folder) => folder.role === "inbox"));
  const hasTrashFolder = $derived(folders.some((folder) => folder.role === "trash"));
  /** Архивация недоступна в корзине, спаме и самом архиве. */
  const archiveState = $derived(archiveActionState(activeFolder?.role, hasArchiveFolder));
  const unarchiveState = $derived(
    unarchiveActionState(activeFolder?.role, hasInboxFolder),
  );
  const archiveEligible = $derived(archiveState.eligible);
  const archiveAvailable = $derived(isGmailAccount ? archiveEligible : archiveState.available);
  const archiveHint = $derived(
    isGmailAccount ? null : archiveState.missingHint ? t("bulk.noArchiveFolder") : null,
  );
  const inSpamFolder = $derived(activeFolder?.role === "spam");
  const selectedCount = $derived(selectionCount(selectAllFolder, folderTotal, selectedIds));
  const inDraftsFolder = $derived(activeFolder?.role === "drafts");
  const gmailSpamEligible = $derived(
    gmailWritable && !inTrashFolder && !inSpamFolder && !inDraftsFolder && activeFolder?.role !== "sent",
  );
  const deleteState = $derived(deleteActionState(activeFolder?.role, hasTrashFolder));
  let drafts = $state<DraftView[]>([]);
  let draftsLoading = $state(false);
  let draftsError = $state<string | null>(null);
  let draftsActionError = $state<string | null>(null);
  let draftDeleteBusy = $state<string | null>(null);
  let draftsSeq = 0;
  let composeDraftId = $state<string | null>(null);
  let composeInitial = $state<ComposeDraft | null>(null);
  let composeSession = $state(0);

  const syncText = $derived.by(() => {
    if (syncing === "account") {
      if (!syncProgress) return t("app.syncPreparing");
      const stateLabel =
        syncProgress.state === "started"
          ? t("app.syncStateStarted")
          : syncProgress.state === "done"
            ? t("app.syncStateDone")
            : syncProgress.state === "error"
              ? t("app.syncStateError")
              : syncProgress.state;
      return t("app.syncFolderProgress", {
        index: syncProgress.index,
        total: syncProgress.total,
        name: syncProgress.mailboxName,
        state: stateLabel,
      });
    }
    if (syncing === "folder") return t("app.refreshingFolder");
    return syncStatus;
  });

  function describe(error: unknown): string {
    if (typeof error === "string") return error;
    if (typeof error === "object" && error !== null && "message" in error) {
      const message = (error as { message?: unknown }).message;
      if (typeof message === "string" && message !== "") return message;
    }
    if (error instanceof Error) return error.message;
    return t("common.unknownError");
  }

  async function checkConnection() {
    probing = true;
    probeError = null;
    try {
      connection = await getAppInfo();
    } catch (error) {
      connection = null;
      probeError = describe(error);
    } finally {
      probing = false;
    }
  }

  /** Загружает письма папки. Если `keepId` ещё есть в списке (например, после
   *  синхронизации), выбор остаётся на нём. */
  async function loadMessages(mailboxId: number, keepId: number | null = null) {
    if (newsletterView !== null) return;
    if (folders.find((f) => f.id === mailboxId)?.role === "drafts") return;
    const seq = ++listSeq;
    const accountId = activeAccountId;
    const sort = sortForFolder(sortMap, mailboxId);
    listLoading = true;
    loadingMore = false;
    listError = null;
    nextCursor = null;
    try {
      const [page, counts] = await Promise.all([
        listMessages(mailboxId, { sort, filter: messageFilter }),
        countMessages(mailboxId),
      ]);
      if (
        isStaleResponse(seq, listSeq) ||
        activeFolderId !== mailboxId ||
        accountId !== activeAccountId
      ) {
        return;
      }
      const loaded = page.messages;
      messages = loaded;
      nextCursor = page.next_cursor;
      folderTotal = counts.total;
      folderUnread = counts.unread;
      // После обновления папки старое выделение не переносится на новый список.
      selectedIds = new Set();
      selectAllFolder = false;
      selectedId = selectionAfterListLoad(keepId, loaded);
    } catch (error) {
      if (
        isStaleResponse(seq, listSeq) ||
        activeFolderId !== mailboxId ||
        accountId !== activeAccountId
      ) {
        return;
      }
      messages = [];
      nextCursor = null;
      selectedIds = new Set();
      selectAllFolder = false;
      listError = describe(error);
    } finally {
      if (!isStaleResponse(seq, listSeq) && accountId === activeAccountId) listLoading = false;
    }
  }

  /** Догружает следующую страницу той же папки и сортировки (без дублей). */
  /** Открывает существующий список в режиме «письма рассылки/отправителя». */
  async function openNewsletter(mode: "list" | "sender", key: string, label: string) {
    const accountId = activeAccountId;
    if (!accountId) return;
    const seq = ++newsletterSeq;
    const request = { accountId, seq };
    listSeq++;
    newsletterView = { mode, key, label, total: 0 };
    newsletterItems = [];
    newsletterError = null;
    newsletterLoading = true;
    selectedId = null;
    selectedIds = new Set();
    selectAllFolder = false;
    bulkError = null;
    bulkNotice = null;
    const stale = () =>
      destroyed || isStaleAccountResponse(request, { accountId: activeAccountId, seq: newsletterSeq });
    try {
      const result = await fetchNewsletterMessages(
        accountId,
        mode === "list" ? key : null,
        mode === "sender" ? key : null,
      );
      if (stale()) return;
      newsletterItems = result.messages;
      newsletterView = {
        mode: result.mode,
        key: result.key,
        label,
        total: result.total,
      };
    } catch (error) {
      if (stale()) return;
      newsletterError = describe(error);
    } finally {
      if (!stale()) newsletterLoading = false;
    }
  }

  function closeNewsletter() {
    if (newsletterView === null) return;
    newsletterSeq++;
    newsletterView = null;
    newsletterItems = [];
    newsletterError = null;
    newsletterLoading = false;
    if (activeFolderId !== null) void loadMessages(activeFolderId, selectedId);
  }

  async function loadMoreMessages() {
    if (newsletterView !== null) return;
    const mailboxId = activeFolderId;
    const cursor = nextCursor;
    if (mailboxId === null || !canLoadMore(cursor !== null, listLoading, loadingMore)) return;
    const seq = listSeq;
    const accountId = activeAccountId;
    const sort = activeSort;
    const filter = messageFilter;
    const stale = () =>
      isStaleResponse(seq, listSeq) ||
      activeFolderId !== mailboxId ||
      accountId !== activeAccountId;
    loadingMore = true;
    try {
      const page = await listMessages(mailboxId, { sort, filter, cursor });
      if (stale()) return;
      messages = appendPage(messages, page.messages);
      nextCursor = page.next_cursor;
    } catch (error) {
      if (stale()) return;
      listError = describe(error);
    } finally {
      if (!stale()) loadingMore = false;
    }
  }

  /** Меняет сортировку текущей папки, запоминает её и перечитывает первую страницу. */
  function changeSort(sort: MessageSort) {
    if (newsletterView !== null) return;
    const folderId = activeFolderId;
    if (folderId === null || sort === activeSort) return;
    sortMap = saveSortForFolder(storageRef, sortMap, folderId, sort);
    // Не догружать старую последовательность: курсор и ответы сбрасываются.
    ++listSeq;
    loadingMore = false;
    nextCursor = null;
    selectedIds = new Set();
    selectAllFolder = false;
    void loadMessages(folderId, selectedId);
  }

  /** Меняет фильтр списка, запоминает выбор и перечитывает первую страницу. */
  function changeFilter(filter: MessageFilter) {
    if (newsletterView !== null) return;
    const folderId = activeFolderId;
    if (folderId === null || !isFilterChange(messageFilter, filter)) return;
    messageFilter = saveMessageFilter(storageRef, filter);
    // Курсор от другого фильтра недействителен; ответы прошлой загрузки устарели.
    ++listSeq;
    listLoading = false;
    loadingMore = false;
    nextCursor = null;
    selectedIds = new Set();
    selectAllFolder = false;
    void loadMessages(folderId, selectedId);
  }

  /** Сбрасывает всё состояние почтового контекста при смене активного аккаунта
   *  и делает ответы запросов прежнего аккаунта устаревшими. */
  function resetAccountContext() {
    syncSeq++;
    listSeq++;
    newsletterSeq++;
    draftsSeq++;
    bulkSeq++;
    accountMenuOpen = false;
    activeFolderId = null;
    messages = [];
    selectedId = null;
    selectedIds = new Set();
    selectAllFolder = false;
    folderTotal = 0;
    folderUnread = 0;
    nextCursor = null;
    listLoading = false;
    loadingMore = false;
    listError = null;
    newsletterView = null;
    newsletterItems = [];
    newsletterError = null;
    newsletterLoading = false;
    drafts = [];
    draftsLoading = false;
    draftsError = null;
    draftsActionError = null;
    bulkBusy = null;
    bulkNotice = null;
    bulkError = null;
    bulkErrors = [];
    confirmTrash = false;
    confirmDeleteForever = false;
    syncing = "idle";
    syncProgress = null;
    syncStatus = null;
    syncError = null;
    syncFailures = [];
    syncMessageFailures = [];
    syncFailedMessages = 0;
    seenNotice = null;
  }

  /** Открывает папку активного аккаунта: текущую, если она ему принадлежит, иначе первую. */
  async function loadAccountFolder(account: AccountView | null, keepId: number | null = null) {
    const folder =
      account?.mailboxes.find((m) => m.id === activeFolderId) ?? account?.mailboxes[0] ?? null;
    activeFolderId = folder?.id ?? null;
    if (!folder) {
      messages = [];
      drafts = [];
      selectedId = null;
      return;
    }
    if (folder.role === "drafts") {
      messages = [];
      selectedId = null;
      folderTotal = 0;
      folderUnread = 0;
      nextCursor = null;
      listError = null;
      void reloadDrafts();
      return;
    }
    await loadMessages(folder.id, keepId);
  }

  function handleWindowClick(event: MouseEvent) {
    if (
      accountMenuOpen &&
      accountSwitchEl &&
      event.target instanceof Node &&
      !accountSwitchEl.contains(event.target)
    ) {
      accountMenuOpen = false;
    }
  }

  function handleWindowKeydown(event: KeyboardEvent) {
    if (event.key === "Escape" && accountMenuOpen) accountMenuOpen = false;
  }

  function selectAccount(id: string) {
    accountMenuOpen = false;
    const nextId = switchAccountId(accounts, activeAccountId, id);
    if (nextId === null || nextId === activeAccountId) return;
    activeAccountId = nextId;
    resetAccountContext();
    const account = accounts.find((item) => item.id === nextId) ?? null;
    void loadAccountFolder(account).catch((error) => (listError = describe(error)));
  }

  async function reloadAccounts(keepSelected = false) {
    const previousAccountId = activeAccountId;
    const keepId = keepSelected ? selectedId : null;
    const loaded = await listAccounts();
    accounts = loaded;
    const nextAccountId = resolveActiveAccountId(loaded, activeAccountId);
    const accountChanged = nextAccountId !== previousAccountId;
    if (accountChanged) {
      activeAccountId = nextAccountId;
      resetAccountContext();
    }
    const account = loaded.find((a) => a.id === nextAccountId) ?? null;
    await loadAccountFolder(account, accountChanged ? null : keepId);
    void reloadDrafts();
  }

  function selectFolder(id: number) {
    if (activeFolderId === id && newsletterView === null) return;
    // Переход в папку закрывает фильтр по рассылке.
    newsletterView = null;
    newsletterItems = [];
    newsletterError = null;
    newsletterLoading = false;
    newsletterSeq++;
    activeFolderId = id;
    selectedId = null;
    selectedIds = new Set();
    selectAllFolder = false;
    folderTotal = 0;
    folderUnread = 0;
    bulkNotice = null;
    bulkError = null;
    bulkErrors = [];
    confirmTrash = false;
    confirmDeleteForever = false;
    bulkSeq++;
    syncStatus = null;
    syncError = null;
    syncFailures = [];
    syncMessageFailures = [];
    syncFailedMessages = 0;
    seenNotice = null;
    if (folders.find((f) => f.id === id)?.role === "drafts") {
      messages = [];
      selectedId = null;
      nextCursor = null;
      listLoading = false;
      listError = null;
      void reloadDrafts();
    } else {
      drafts = [];
      void loadMessages(id);
    }
  }

  /** Загружает черновики активного аккаунта (только для папки «Черновики»). */
  async function reloadDrafts() {
    const seq = ++draftsSeq;
    if (!activeAccount) {
      drafts = [];
      draftsError = null;
      return;
    }
    const accountId = activeAccount.id;
    draftsLoading = true;
    draftsError = null;
    try {
      const loaded = await listDrafts(accountId);
      if (destroyed || seq !== draftsSeq || accountId !== activeAccountId) return;
      drafts = loaded;
    } catch (error) {
      if (destroyed || seq !== draftsSeq || accountId !== activeAccountId) return;
      drafts = [];
      draftsError = describe(error);
    } finally {
      if (!destroyed && seq === draftsSeq && accountId === activeAccountId) {
        draftsLoading = false;
      }
    }
  }

  function openDraft(id: string) {
    composeDraftId = id;
    composeInitial = null;
    composeSession += 1;
    composeOpen = true;
  }

  function openReplyComposer(mode: ReplyMode, body: MessageBodyView) {
    const account = activeAccount;
    if (!account) return;
    composeInitial = buildReplyDraft(
      mode,
      body,
      { id: account.id, email: account.email, username: account.username },
    );
    composeDraftId = null;
    composeSession += 1;
    composeOpen = true;
  }

  async function deleteDraftById(id: string) {
    if (draftDeleteBusy !== null) return;
    draftDeleteBusy = id;
    draftsActionError = null;
    try {
      await deleteDraft(id);
      if (destroyed) return;
      drafts = drafts.filter((draft) => draft.id !== id);
      await reloadAccounts(true).catch(() => undefined);
    } catch (error) {
      if (!destroyed) draftsActionError = describe(error);
    } finally {
      if (!destroyed) draftDeleteBusy = null;
    }
  }

  async function resolveDraftById(id: string, confirmedSent: boolean) {
    if (draftDeleteBusy !== null || !window.confirm(t("drafts.confirmResolution"))) return;
    draftDeleteBusy = id;
    draftsActionError = null;
    try {
      await resolveDraftSend(id, confirmedSent);
      if (!destroyed) await reloadDrafts();
    } catch (error) {
      if (!destroyed) {
        draftsActionError = describe(error);
        await reloadDrafts();
      }
    } finally {
      if (!destroyed) draftDeleteBusy = null;
    }
  }

  async function recoverDraftById(id: string) {
    if (draftDeleteBusy !== null) return;
    draftDeleteBusy = id;
    draftsActionError = null;
    try {
      const result = await recoverDraftSync(id);
      if (!destroyed) {
        await reloadDrafts();
        if (result.kind !== "synced") draftsActionError = result.reason;
      }
    } catch (error) {
      if (!destroyed) draftsActionError = describe(error);
    } finally {
      if (!destroyed) draftDeleteBusy = null;
    }
  }

  async function resolveDraftAppendById(id: string) {
    if (draftDeleteBusy !== null || !window.confirm(t("drafts.confirmNoServerCopyWarning"))) return;
    draftDeleteBusy = id;
    draftsActionError = null;
    try {
      await resolveDraftAppend(id);
      if (!destroyed) await reloadDrafts();
    } catch (error) {
      if (!destroyed) draftsActionError = describe(error);
    } finally {
      if (!destroyed) draftDeleteBusy = null;
    }
  }

  async function resolveDraftDeleteById(id: string) {
    if (draftDeleteBusy !== null || !window.confirm(t("drafts.confirmServerCopyGoneWarning"))) return;
    draftDeleteBusy = id;
    draftsActionError = null;
    try {
      await resolveDraftDelete(id);
      if (!destroyed) await reloadDrafts();
    } catch (error) {
      if (!destroyed) draftsActionError = describe(error);
    } finally {
      if (!destroyed) draftDeleteBusy = null;
    }
  }

  function toggleSelected(id: number, checked: boolean) {
    if (selectAllFolder) {
      // Снятие/возврат одного письма в режиме «вся папка» переводит выбор
      // в явный список загруженных писем — серверный UID-список не меняем.
      selectAllFolder = false;
      const next = new Set(messages.map((message) => message.id));
      if (checked) next.add(id);
      else next.delete(id);
      selectedIds = next;
      return;
    }
    const next = new Set(selectedIds);
    if (checked) next.add(id);
    else next.delete(id);
    selectedIds = next;
  }

  function toggleAllSelected(checked: boolean) {
    selectAllFolder = false;
    selectedIds = checked ? new Set(messages.map((message) => message.id)) : new Set();
  }

  function selectAllInFolder() {
    selectedIds = new Set();
    selectAllFolder = true;
  }

  function clearSelection() {
    selectedIds = new Set();
    selectAllFolder = false;
    confirmTrash = false;
    confirmDeleteForever = false;
  }

  async function runBulk(kind: BulkKind, explicitIds?: number[]) {
    if (gmailReadOnly) {
      bulkError = gmailDisabledReason;
      return;
    }
    if (!activeFolder || bulkBusy !== null || syncBusy) return;
    if (kind === "archive" && !archiveAvailable) {
      bulkError = t("bulk.noArchiveFolder");
      return;
    }
    if (kind === "unarchive" && !unarchiveState.available) {
      bulkError = t("bulk.noInboxFolder");
      return;
    }
    // Восстановление и удаление навсегда работают по списку писем, а не по
    // серверной выборке всей папки: передаём все загруженные, если выбран
    // режим «вся папка».
    const trashOnly =
      kind === "restore" ||
      kind === "deleteForever" ||
      (gmailWritable && (kind === "spam" || kind === "unread"));
    const wholeFolder =
      explicitIds === undefined && !trashOnly && bulkTarget(selectAllFolder, kind) === "folder";
    const ids =
      explicitIds ??
      (wholeFolder
        ? []
        : messages
            .filter((message) => selectAllFolder || selectedIds.has(message.id))
            .map((message) => message.id));
    if (kind !== "allSeen" && !wholeFolder && ids.length === 0) return;
    const folderId = activeFolder.id;
    const accountId = activeAccountId;
    const seq = ++bulkSeq;
    const stale = () =>
      destroyed || seq !== bulkSeq || accountId !== activeAccountId;
    bulkBusy = kind;
    bulkNotice = null;
    bulkError = null;
    bulkErrors = [];
    confirmTrash = false;
    confirmDeleteForever = false;
    try {
      const result =
        kind === "allSeen" || (kind === "seen" && wholeFolder)
          ? await markMailboxSeen(folderId)
          : kind === "seen"
            ? await markMessagesSeen(folderId, ids)
            : kind === "unread"
              ? await markMessagesUnread(folderId, ids)
              : kind === "restore"
              ? await restoreFromTrash(folderId, ids)
              : kind === "deleteForever"
                ? await deleteForever(folderId, ids)
                : wholeFolder
                  ? await moveMailboxMessages(
                      folderId,
                      kind === "unarchive" ? "inbox" : kind,
                    )
                  : await moveMessages(
                      folderId,
                      ids,
                      kind === "unarchive" ? "inbox" : kind,
                    );
      if (stale()) return;
      const seen = kind === "seen" || kind === "allSeen" || kind === "unread";
      if (seen && result.processed === 0 && result.failed === 0) {
        bulkNotice = t(
          kind === "unread" ? "bulk.unreadAlready" : "bulk.seenAlreadyRead",
          { count: result.requested },
        );
      } else if (trashOnly && kind === "restore") {
        const key =
          result.failed > 0 ? "bulk.partialRestored" : "bulk.doneRestored";
        let notice = t(key, {
          processed: result.processed,
          requested: result.requested,
          failed: result.failed,
        });
        const restored = (result as RestoreResult).restored;
        const fallback = restored.filter((item) => item.fellBackToInbox).length;
        if (fallback > 0) {
          notice += `; ${t("bulk.restoredFallback", { count: fallback })}`;
        }
        bulkNotice = notice;
      } else if (kind === "unread") {
        const key = result.failed > 0 ? "bulk.partialUnread" : "bulk.doneUnread";
        bulkNotice = t(key, {
          processed: result.processed,
          requested: result.requested,
          failed: result.failed,
        });
      } else if (kind === "deleteForever") {
        const key = result.failed > 0 ? "bulk.partialDeleted" : "bulk.doneDeleted";
        bulkNotice = t(key, {
          processed: result.processed,
          requested: result.requested,
          failed: result.failed,
        });
      } else {
        const key = result.failed > 0 ? "bulk.partialMoved" : "bulk.doneMoved";
        bulkNotice = t(key, {
          processed: result.processed,
          requested: result.requested,
          failed: result.failed,
        });
      }
      bulkErrors = result.errors;
      await reloadAccounts(true);
    } catch (error) {
      if (stale()) return;
      bulkError = describe(error);
    } finally {
      if (!stale()) bulkBusy = null;
    }
  }

  function toggleFolder(key: string) {
    const next = new Set(collapsedFolders);
    if (next.has(key)) next.delete(key);
    else next.add(key);
    collapsedFolders = next;
  }

  async function syncActive() {
    if (!activeAccount || !activeFolder || syncBusy || gmailPermissionMissing) return;
    const seq = ++syncSeq;
    syncing = "folder";
    syncStatus = null;
    syncError = null;
    syncFailures = [];
    syncMessageFailures = [];
    syncFailedMessages = 0;
    listError = null;
    const folderId = activeFolder.id;
    const accountId = activeAccount.id;
    try {
      const summary = await syncMailbox(accountId, folderId);
      if (destroyed || seq !== syncSeq || accountId !== activeAccountId) return;
      syncMessageFailures = summary.failures ?? [];
      syncFailedMessages = summary.failed ?? 0;
      syncStatus = `${t("app.syncFolderResult", {
        fetched: summary.fetched,
        stored: summary.stored,
        duplicates: summary.duplicates,
      })}${syncFailedMessages > 0 ? `; ${t("app.syncFailedMessages", { failed: syncFailedMessages })}` : ""}`;
      await reloadAccounts(true);
    } catch (error) {
      if (destroyed || seq !== syncSeq || accountId !== activeAccountId) return;
      syncError = describe(error);
    } finally {
      if (!destroyed && seq === syncSeq) syncing = "idle";
    }
  }

  async function syncAll() {
    if (!activeAccount || syncBusy || gmailPermissionMissing) return;
    const seq = ++syncSeq;
    syncing = "account";
    syncStatus = null;
    syncError = null;
    syncFailures = [];
    syncMessageFailures = [];
    syncFailedMessages = 0;
    syncProgress = null;
    listError = null;
    const accountId = activeAccount.id;
    try {
      const result = await syncAccount(accountId);
      if (destroyed || seq !== syncSeq || accountId !== activeAccountId) return;
      syncFailures = result.results.filter((folder) => !folder.ok);
      syncMessageFailures = result.results.flatMap((folder) => folder.summary?.failures ?? []);
      syncFailedMessages =
        result.failedMessages ??
        result.results.reduce((sum, folder) => sum + (folder.summary?.failed ?? 0), 0);
      syncStatus =
        result.foldersFailed === 0
          ? `${t("app.syncAllDone", {
              succeeded: result.foldersSucceeded,
              total: result.foldersTotal,
              fetched: result.fetched,
              stored: result.stored,
            })}${syncFailedMessages > 0 ? `; ${t("app.syncFailedMessages", { failed: syncFailedMessages })}` : ""}`
          : `${t("app.syncAllPartial", {
              succeeded: result.foldersSucceeded,
              total: result.foldersTotal,
              failedFolders: result.foldersFailed,
              fetched: result.fetched,
            })}`;
      await reloadAccounts(true);
    } catch (error) {
      if (destroyed || seq !== syncSeq || accountId !== activeAccountId) return;
      syncError = describe(error);
    } finally {
      if (!destroyed && seq === syncSeq) {
        syncing = "idle";
        syncProgress = null;
      }
    }
  }

  /** Письмо открыто в просмотрщике: непрочитанное помечается прочитанным на
   *  сервере, и только после успеха — локально. Повторные запросы для одного
   *  письма не отправляются, пока идёт предыдущий. */
  async function handleOpened(messageId: number) {
    if (gmailReadOnly) return;
    const target = messages.find((message) => message.id === messageId);
    if (!target || !target.is_unread || seenPending.has(messageId)) return;
    seenPending.add(messageId);
    try {
      await markMessageSeen(messageId);
      if (destroyed) return;
      seenNotice = null;
      messages = messages.map((message) =>
        message.id === messageId ? { ...message, is_unread: false } : message,
      );
      const folderId = target.folder_id;
      accounts = accounts.map((account) => ({
        ...account,
        mailboxes: account.mailboxes.map((mailbox) =>
          mailbox.id === folderId && mailbox.unreadCount > 0
            ? { ...mailbox, unreadCount: mailbox.unreadCount - 1 }
            : mailbox,
        ),
      }));
    } catch (error) {
      if (destroyed) return;
      seenNotice = describe(error);
    } finally {
      seenPending.delete(messageId);
    }
  }

  function startResize(kind: ColumnKind, event: PointerEvent) {
    if (event.button !== 0) return;
    event.preventDefault();
    dragState = { kind, startX: event.clientX, startColumns: { ...columns } };
    (event.currentTarget as HTMLElement).setPointerCapture?.(event.pointerId);
  }

  function moveResize(event: PointerEvent) {
    if (!dragState) return;
    const delta = event.clientX - dragState.startX;
    columns = resizeColumns(dragState.kind, dragState.startColumns, delta, viewportWidth);
  }

  function endResize(event: PointerEvent) {
    if (!dragState) return;
    const el = event.currentTarget as HTMLElement;
    if (el.hasPointerCapture?.(event.pointerId)) el.releasePointerCapture(event.pointerId);
    dragState = null;
    saveColumns(typeof localStorage === "undefined" ? null : localStorage, columns);
  }

  function resizeWithKeyboard(kind: ColumnKind, event: KeyboardEvent) {
    const step = event.shiftKey ? 48 : 16;
    if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
      event.preventDefault();
      const delta = event.key === "ArrowLeft" ? -step : step;
      columns = resizeColumns(kind, columns, delta, viewportWidth);
      saveColumns(typeof localStorage === "undefined" ? null : localStorage, columns);
    } else if (event.key === "Home" || event.key === "End") {
      event.preventDefault();
      columns =
        event.key === "Home"
          ? clampColumns({ ...DEFAULT_COLUMNS }, viewportWidth)
          : resizeColumns(kind, { ...DEFAULT_COLUMNS }, 1000, viewportWidth);
      saveColumns(typeof localStorage === "undefined" ? null : localStorage, columns);
    }
  }

  function resetColumns() {
    columns = clampColumns({ ...DEFAULT_COLUMNS }, viewportWidth);
    saveColumns(typeof localStorage === "undefined" ? null : localStorage, columns);
  }

  function applyViewport() {
    viewportWidth = window.innerWidth;
    columns = clampColumns(columns, viewportWidth);
  }

  onMount(async () => {
    const storage = typeof localStorage === "undefined" ? null : localStorage;
    storageRef = storage;
    sortMap = loadSortMap(storage);
    messageFilter = loadMessageFilter(storage);
    viewportWidth = window.innerWidth;
    columns = clampColumns(loadColumns(storage), viewportWidth);
    window.addEventListener("resize", applyViewport);

    try {
      progressUnlisten = await onSyncProgress((progress) => {
        if (progress.accountId !== activeAccountId) return;
        syncProgress = progress;
      });
    } catch {
      // Без событий прогресса синхронизация всё равно завершится и вернёт итог.
    }

    try {
      accountSyncedUnlisten = await onAccountSynced((event) => {
        void handleAccountSynced(event, {
          isDestroyed: () => destroyed,
          activeAccountId: () => activeAccountId,
          reloadAccounts: (keepSelected) => reloadAccounts(keepSelected),
          inDraftsFolder: () => inDraftsFolder,
          reloadDrafts: () => void reloadDrafts(),
          onError: (error) => {
            syncError = describe(error);
          },
        });
      });
    } catch {
      // Отсутствие события не мешает отправке и ручной синхронизации.
    }

    void getAppSettings()
      .then((stored) => {
        if (!destroyed) privacy = normalizeAppSettings(stored);
      })
      .catch(() => {
        // Ошибка чтения настроек не блокирует приложение: остаются безопасные значения.
      });

    try {
      await reloadAccounts();
      await checkConnection();
    } catch (error) {
      loadError = describe(error);
    }
  });

  onDestroy(() => {
    destroyed = true;
    window.removeEventListener("resize", applyViewport);
    progressUnlisten?.();
    accountSyncedUnlisten?.();
  });
</script>

<svelte:window onclick={handleWindowClick} onkeydown={handleWindowKeydown} />

<div
  class="app"
  class:resizing={dragState !== null}
  style={`--sidebar-w: ${columns.sidebar}px; --list-w: ${columns.list}px;`}
>
  <header class="topbar">
    <div class="brand">
      <span class="brand-mark" aria-hidden="true">R</span>
      <span class="brand-name">RustMail</span>
        {#if smtpTestProfile || draftRecoveryProfile}
          <span class="smtp-test-badge" role="status">{draftRecoveryProfile ? "DRAFT RECOVERY TEST PROFILE" : "SMTP TEST PROFILE"}</span>
      {/if}
    </div>

    <button
      type="button"
      class="compose-open"
      onclick={() => {
        composeDraftId = null;
        composeInitial = null;
        composeSession += 1;
        composeOpen = true;
      }}
      disabled={accounts.length === 0}
      title={t("compose.openTitle")}
    >
      <svg width="14" height="14" viewBox="0 0 16 16" aria-hidden="true">
        <path
          d="M11.5 2.5l2 2L5 13H3v-2l8.5-8.5z"
          fill="none"
          stroke="currentColor"
          stroke-width="1.5"
          stroke-linejoin="round"
        />
      </svg>
      <span>{t("compose.open")}</span>
    </button>

    <span class="status" class:error={probeError !== null || loadError !== null}>
      {#if loadError}
        {t("app.loadError", { error: loadError })}
      {:else if probeError}
        {t("app.probeError", { error: probeError })}
      {:else if connection}
        {t("app.version", { version: connection.version, core: connection.core_version })}
      {:else if probing}
        {t("app.probing")}
      {:else}
        {t("app.ready")}
      {/if}
    </span>

    <button
      class="probe"
      onclick={resetColumns}
      disabled={columnsAreDefault}
      title={t("app.resetColumnsTitle")}
    >
      {t("app.resetColumns")}
    </button>

    <button class="probe" onclick={checkConnection} disabled={probing}>
      {t("app.checkConnection")}
    </button>


    <button class="probe" onclick={() => (accountsOpen = true)}>{t("app.accounts")}</button>
  </header>

  <aside class="sidebar" aria-label={t("app.folders")}>
    {#if activeAccount}
      <div class="account-switch" bind:this={accountSwitchEl}>
        <button
          type="button"
          class="account account-trigger"
          aria-haspopup="menu"
          aria-expanded={accountMenuOpen}
          aria-controls="account-switch-menu"
          aria-label={t("app.switchAccountAria", { email: activeAccount.email })}
          onclick={() => (accountMenuOpen = !accountMenuOpen)}
        >
          <span class="avatar" aria-hidden="true">
            {accountDisplayName(activeAccount).slice(0, 1).toUpperCase()}
          </span>
          <span class="account-text">
            <span class="account-name">{accountDisplayName(activeAccount)}</span>
            <span class="account-email">{activeAccount.email}</span>
          </span>
          <svg
            class="account-chevron"
            width="12"
            height="12"
            viewBox="0 0 12 12"
            aria-hidden="true"
          >
            <path
              d="M2.5 4.2 L6 7.8 L9.5 4.2"
              fill="none"
              stroke="currentColor"
              stroke-width="1.5"
              stroke-linecap="round"
              stroke-linejoin="round"
            />
          </svg>
        </button>
        {#if accountMenuOpen}
          <div
            class="account-menu"
            id="account-switch-menu"
            role="menu"
            aria-label={t("app.switchAccountListAria")}
          >
            {#each accounts as account (account.id)}
              <button
                type="button"
                class="account-option"
                class:active={account.id === activeAccount.id}
                role="menuitemradio"
                aria-checked={account.id === activeAccount.id}
                onclick={() => selectAccount(account.id)}
              >
                <span class="avatar avatar-small" aria-hidden="true">
                  {accountDisplayName(account).slice(0, 1).toUpperCase()}
                </span>
                <span class="account-text">
                  <span class="account-name">{accountDisplayName(account)}</span>
                  <span class="account-email">{account.email}</span>
                  <span class="account-provider">{t(accountProviderKey(account))}</span>
                </span>
                {#if account.id === activeAccount.id}
                  <svg
                    class="account-check"
                    width="14"
                    height="14"
                    viewBox="0 0 14 14"
                    aria-hidden="true"
                  >
                    <path
                      d="M2.5 7.5 L5.5 10.5 L11.5 3.5"
                      fill="none"
                      stroke="currentColor"
                      stroke-width="1.6"
                      stroke-linecap="round"
                      stroke-linejoin="round"
                    />
                  </svg>
                {/if}
              </button>
            {/each}
          </div>
        {/if}
      </div>
    {:else if !loadError}
      <p class="sidebar-note">{t("app.noAccounts")}</p>
    {/if}

    <p class="sidebar-label">{t("app.folders")}</p>

    <nav class="folders" aria-label={t("app.folderTreeAria")}>
      {#each folderRows as { node, depth } (node.key)}
        <div class="folder-row" style={`--depth: ${depth}`}>
          {#if node.children.length > 0}
            <button
              type="button"
              class="folder-toggle"
              aria-expanded={!collapsedFolders.has(node.key)}
              aria-label={collapsedFolders.has(node.key)
                ? t("app.expandFolder", { name: node.label })
                : t("app.collapseFolder", { name: node.label })}
              onclick={() => toggleFolder(node.key)}
            >
              <svg
                class="chevron"
                class:collapsed={collapsedFolders.has(node.key)}
                width="10"
                height="10"
                viewBox="0 0 10 10"
                aria-hidden="true"
              >
                <path
                  d="M2 3.2 L5 6.6 L8 3.2"
                  fill="none"
                  stroke="currentColor"
                  stroke-width="1.5"
                  stroke-linecap="round"
                  stroke-linejoin="round"
                />
              </svg>
            </button>
          {:else}
            <span class="folder-toggle-spacer" aria-hidden="true"></span>
          {/if}

          {#if node.mailbox}
            <button
              class="folder"
              class:active={activeFolder?.id === node.mailbox.id}
              title={node.title}
              onclick={() => node.mailbox && selectFolder(node.mailbox.id)}
            >
              <span class="folder-name">{node.label}</span>
              {#if node.mailbox.role === "drafts"}
                {#if drafts.length > 0}
                  <span class="badge">{drafts.length}</span>
                {/if}
              {:else if node.mailbox.unreadCount > 0}
                <span class="badge">{node.mailbox.unreadCount}</span>
              {/if}
            </button>
          {:else}
            <button
              class="folder folder-group"
              title={node.title}
              onclick={() => toggleFolder(node.key)}
            >
              <span class="folder-name">{node.label}</span>
            </button>
          {/if}
        </div>
      {/each}
    </nav>

    <footer class="sidebar-footer">{t("app.localDb")}</footer>

    <div
      class="col-resizer"
      role="slider"
      aria-orientation="vertical"
      aria-label={t("app.sidebarWidthAria")}
      aria-valuenow={columns.sidebar}
      aria-valuemin={SIDEBAR_MIN}
      aria-valuemax={SIDEBAR_MAX}
      tabindex="0"
      onpointerdown={(event) => startResize("sidebar", event)}
      onpointermove={moveResize}
      onpointerup={endResize}
      onpointercancel={endResize}
      onkeydown={(event) => resizeWithKeyboard("sidebar", event)}
    ></div>
  </aside>

  {#if loadError}
    <div class="fatal">
      <h2>{t("app.fatalTitle")}</h2>
      <p>
        {t("app.fatalBody")}
      </p>
    </div>
  {:else if !activeFolder}
    <div class="fatal">
      <h2>{t("app.noFoldersTitle")}</h2>
      <p>{t("app.noFoldersBody")}</p>
    </div>
  {:else}
    <section class="list-column">
      <div class="list-toolbar">
        <button
          class="probe"
          onclick={syncActive}
          disabled={syncBusy || gmailPermissionMissing}
          title={gmailPermissionMissing ? gmailDisabledReason : t("app.refreshFolderTitle")}
        >
          {syncing === "folder" ? t("app.refreshingFolder") : t("app.refreshFolder")}
        </button>
        <button
          class="probe"
          onclick={syncAll}
          disabled={syncBusy || gmailPermissionMissing}
          title={gmailPermissionMissing ? gmailDisabledReason : t("app.refreshAllTitle")}
        >
          {syncing === "account" ? t("app.refreshingAll") : t("app.refreshAll")}
        </button>
        <button
          class="probe"
          onclick={() => void runBulk("allSeen")}
          disabled={gmailReadOnly || syncBusy || bulkActive || listLoading || messages.length === 0}
          title={gmailReadOnly ? gmailDisabledReason : undefined}
        >
          {bulkBusy === "allSeen" ? t("bulk.working") : t("bulk.markAllSeen")}
        </button>
      </div>
      {#if gmailReadOnly}
        <div class="bulk-hint" role="status">{gmailDisabledReason}</div>
      {/if}

      {#if selectedCount > 0}
        <div class="bulk-bar" role="region" aria-label={t("bulk.selectionAria", { count: selectedCount })}>
          <span class="bulk-count">
            {selectAllFolder && !inTrashFolder
              ? t("bulk.selectedAllInFolder", { count: folderTotal })
              : t("bulk.selectedLoaded", { count: selectedCount })}
          </span>
          {#if !inTrashFolder && canSelectAllInFolder(selectAllFolder, folderTotal, selectedCount)}
            <button
              class="probe"
              onclick={selectAllInFolder}
              disabled={bulkActive || syncBusy || folderTotal === 0}
            >
              {t("bulk.selectAllFolder", { count: folderTotal })}
            </button>
          {/if}
          <button
            class="probe"
            onclick={() => void runBulk("seen")}
            disabled={gmailReadOnly || bulkActive || syncBusy}
          >
            {bulkBusy === "seen" ? t("bulk.working") : t("bulk.markSeen")}
          </button>
          {#if gmailWritable}
            <button
              class="probe"
              onclick={() => void runBulk("unread")}
              disabled={bulkActive || syncBusy}
            >
              {bulkBusy === "unread" ? t("bulk.working") : t("bulk.markUnread")}
            </button>
          {/if}
          {#if inTrashFolder}
            <button
              class="probe"
              onclick={() => void runBulk("restore")}
              disabled={gmailReadOnly || bulkActive || syncBusy}
            >
              {bulkBusy === "restore" ? t("bulk.working") : t("bulk.restore")}
            </button>
            {#if !isGmailAccount}
              <button
                class="probe danger"
                onclick={() => (confirmDeleteForever = true)}
                disabled={gmailReadOnly || bulkActive || syncBusy}
              >
                {bulkBusy === "deleteForever" ? t("bulk.working") : t("bulk.deleteForever")}
              </button>
            {/if}
          {:else if inSpamFolder && gmailWritable}
            <button
              class="probe"
              onclick={() => void runBulk("restore")}
              disabled={bulkActive || syncBusy}
            >
              {bulkBusy === "restore" ? t("bulk.working") : t("bulk.restore")}
            </button>
          {:else}
            {#if archiveEligible}
              {#if archiveAvailable}
                <button
                  class="probe"
                  onclick={() => void runBulk("archive")}
                  disabled={gmailReadOnly || bulkActive || syncBusy}
                >
                  {bulkBusy === "archive" ? t("bulk.archiving") : t("bulk.archive")}
                </button>
              {:else}
                <span class="bulk-hint" role="status">{t("bulk.noArchiveFolder")}</span>
              {/if}
            {:else if unarchiveState.eligible}
              {#if unarchiveState.available}
                <button
                  class="probe"
                  onclick={() => void runBulk("unarchive")}
                  disabled={gmailReadOnly || bulkActive || syncBusy}
                >
                  {bulkBusy === "unarchive" ? t("bulk.unarchiving") : t("bulk.unarchive")}
                </button>
              {:else}
                <span class="bulk-hint" role="status">{t("bulk.noInboxFolder")}</span>
              {/if}
            {/if}
            {#if gmailSpamEligible}
              <button
                class="probe"
                onclick={() => void runBulk("spam")}
                disabled={bulkActive || syncBusy}
              >
                {bulkBusy === "spam" ? t("bulk.working") : t("bulk.spam")}
              </button>
            {/if}
            {#if hasTrashFolder}
              <button
                class="probe"
                onclick={() => (confirmTrash = true)}
                disabled={gmailReadOnly || bulkActive || syncBusy}
              >
                {bulkBusy === "trash" ? t("bulk.working") : t("bulk.trash")}
              </button>
            {/if}
          {/if}
          <button class="probe" onclick={clearSelection} disabled={bulkActive}>
            {t("bulk.clear")}
          </button>
        </div>
      {/if}
      {#if confirmTrash}
        <div class="bulk-confirm" role="alertdialog" aria-label={t("accounts.deleteConfirmAria")}>
          <span>{t("bulk.confirmTrash", { count: selectedCount })}</span>
          <button
            class="probe danger"
            onclick={() => void runBulk("trash")}
            disabled={bulkActive}
          >
            {t("bulk.trash")}
          </button>
          <button class="probe" onclick={() => (confirmTrash = false)} disabled={bulkActive}>
            {t("common.cancel")}
          </button>
        </div>
      {/if}
      {#if confirmDeleteForever}
        <div class="bulk-confirm" role="alertdialog" aria-label={t("bulk.deleteForever")}>
          <span>{t("bulk.confirmDeleteForever", { count: selectedCount })}</span>
          <button
            class="probe danger"
            onclick={() => void runBulk("deleteForever")}
            disabled={bulkActive}
          >
            {t("bulk.deleteForever")}
          </button>
          <button class="probe" onclick={() => (confirmDeleteForever = false)} disabled={bulkActive}>
            {t("common.cancel")}
          </button>
        </div>
      {/if}

      {#if syncText}
        <p class="sync-status" class:error={syncError !== null} role="status" aria-live="polite">
          {syncText}
        </p>
      {/if}
      {#if syncError}
        <p class="list-error" role="alert">
          {t("app.syncErrorPrefix", { error: syncError })}
        </p>
      {/if}
      {#if syncFailures.length > 0}
        <ul class="sync-failures" aria-label={t("app.syncFailuresAria")}>
          {#each syncFailures as failure (failure.mailboxId)}
            <li role="alert">
              {t("app.syncFailureItem", {
                name: failure.mailboxName,
                reason: failure.error ?? t("common.unknownError"),
              })}
            </li>
          {/each}
        </ul>
      {/if}
      {#if syncMessageFailures.length > 0}
        <ul class="sync-failures" aria-label={t("app.syncFailedMessages", { failed: syncMessageFailures.length })}>
          {#each syncMessageFailures as failure, index (index)}
            <li role="alert">
              UID {failure.uid}: {failure.reason}
            </li>
          {/each}
        </ul>
      {/if}
      {#if bulkNotice}
        <p class="sync-status" role="status" aria-live="polite">{bulkNotice}</p>
      {/if}
      {#if bulkError}
        <p class="list-error" role="alert">
          {t("bulk.failed", { error: bulkError })}
        </p>
      {/if}
      {#if bulkErrors.length > 0}
        <ul class="sync-failures" aria-label={t("bulk.errorsAria")}>
          {#each bulkErrors as error, index (index)}
            <li role="alert">{error}</li>
          {/each}
        </ul>
      {/if}
      {#if seenNotice}
        <p class="list-error" role="alert">
          {t("app.seenError", { error: seenNotice })}
        </p>
      {/if}
      {#if listError}
        <p class="list-error" role="alert">{listError}</p>
      {/if}
      {#if newsletterView}
        <div class="newsletter-banner" role="region" aria-label={t("newsletter.browseAria")}>
          <button type="button" class="probe" onclick={closeNewsletter}>
            {t("newsletter.browseBack")}
          </button>
          <div class="newsletter-banner-text">
            <strong>
              {newsletterView.mode === "list"
                ? t("newsletter.browseTitle")
                : t("newsletter.browseTitleSender")}: {newsletterView.label}
            </strong>
            {#if newsletterView.mode === "sender"}
              <span>{t("newsletter.browseFallback", { sender: newsletterView.key })}</span>
            {/if}
          </div>
        </div>
      {/if}
      {#if inDraftsFolder && !newsletterView}
        <DraftListView
          {drafts}
          loading={draftsLoading}
          error={draftsError ?? draftsActionError}
          deletingId={draftDeleteBusy}
          onopen={openDraft}
          ondelete={(id) => void deleteDraftById(id)}
          onresolve={(id, confirmedSent) => void resolveDraftById(id, confirmedSent)}
          onrecover={(id) => void recoverDraftById(id)}
          onresolveappend={(id) => void resolveDraftAppendById(id)}
          onresolvedelete={(id) => void resolveDraftDeleteById(id)}
        />
      {:else if newsletterView}
        {#if newsletterLoading}
          <p class="list-loading" role="status" aria-busy="true">{t("newsletter.browseLoading")}</p>
        {:else if newsletterError}
          <p class="list-error" role="alert">
            {t("newsletter.browseError", { error: newsletterError })}
          </p>
        {:else}
          <p class="list-stats" role="status">
            {t("newsletter.browseCount", {
              total: newsletterView.total,
              shown: newsletterItems.length,
            })}
          </p>
          {#if newsletterItems.length === 0}
            <p class="placeholder">{t("newsletter.browseEmpty")}</p>
          {:else}
            <MailListView
              messages={newsletterItems}
              {selectedId}
              folderName={newsletterView.label}
              hasMore={false}
              onselect={(id) => (selectedId = id)}
            />
          {/if}
        {/if}
      {:else if listLoading}
        <p class="list-loading" role="status" aria-busy="true">{t("app.messagesLoading")}</p>
      {:else}
        <p class="list-stats" role="status">
          {t("app.listStats", {
            total: folderTotal,
            unread: folderUnread,
            loaded: messages.length,
            selected: selectedCount,
          })}
        </p>
        <MailListView
          {messages}
          {selectedId}
          folderName={folderLabel(activeFolder)}
          {selectedIds}
          allInFolder={selectAllFolder}
          sort={activeSort}
          filter={messageFilter}
          hasMore={nextCursor !== null}
          {loadingMore}
          onsortchange={changeSort}
          onfilterchange={changeFilter}
          onloadmore={loadMoreMessages}
          onselect={(id) => (selectedId = id)}
          ontoggle={toggleSelected}
          ontoggleall={toggleAllSelected}
        />
      {/if}

        <div
        class="col-resizer"
        role="slider"
        aria-orientation="vertical"
        aria-label={t("app.listWidthAria")}
        aria-valuenow={columns.list}
        aria-valuemin={LIST_MIN}
        aria-valuemax={LIST_MAX}
        tabindex="0"
        onpointerdown={(event) => startResize("list", event)}
        onpointermove={moveResize}
        onpointerup={endResize}
        onpointercancel={endResize}
        onkeydown={(event) => resizeWithKeyboard("list", event)}
      ></div>
    </section>
    <MessageViewer
      messageId={selectedId}
      onopened={handleOpened}
      archiveAvailable={archiveAvailable && !gmailReadOnly}
      archiveHint={gmailReadOnly ? gmailDisabledReason : archiveHint}
      unarchiveAvailable={unarchiveState.available && !gmailReadOnly}
      unarchiveHint={gmailReadOnly ? gmailDisabledReason : unarchiveState.missingHint ? t("bulk.noInboxFolder") : null}
      unarchiveBusy={viewerActionBusy(bulkBusy, "unarchive")}
      onunarchive={
        unarchiveState.eligible && !gmailReadOnly
          ? () => {
              if (selectedId !== null) void runBulk("unarchive", [selectedId]);
            }
          : undefined
      }
      archiveBusy={viewerActionBusy(bulkBusy, "archive")}
      onarchive={archiveEligible && !gmailReadOnly ? () => {
        if (selectedId !== null) void runBulk("archive", [selectedId]);
      } : undefined}
      deleteAvailable={deleteState.available && !gmailReadOnly}
      deleteHint={gmailReadOnly ? gmailDisabledReason : deleteState.missingHint ? t("bulk.noTrashFolder") : null}
      deleteBusy={viewerActionBusy(bulkBusy, "trash")}
      ondelete={deleteState.eligible && !gmailReadOnly ? () => {
        if (selectedId !== null) void runBulk("trash", [selectedId]);
      } : undefined}
      unreadAvailable={gmailWritable}
      unreadBusy={viewerActionBusy(bulkBusy, "unread")}
      onunread={gmailWritable ? () => {
        if (selectedId !== null) void runBulk("unread", [selectedId]);
      } : undefined}
      spamAvailable={gmailSpamEligible}
      spamBusy={viewerActionBusy(bulkBusy, "spam")}
      onspam={gmailSpamEligible ? () => {
        if (selectedId !== null) void runBulk("spam", [selectedId]);
      } : undefined}
      restoreAvailable={gmailWritable && (inTrashFolder || inSpamFolder)}
      restoreBusy={viewerActionBusy(bulkBusy, "restore")}
      onrestore={gmailWritable && (inTrashFolder || inSpamFolder) ? () => {
        if (selectedId !== null) void runBulk("restore", [selectedId]);
      } : undefined}
      onreply={canReply ? openReplyComposer : undefined}
      accountId={activeAccountId}
      oneClickConfirm={privacy.one_click_confirm}
      autoLoadImages={privacy.auto_load_images}
      onbrowse={(mode, key, label) => void openNewsletter(mode, key, label)}
    />
  {/if}


  {#if composeOpen}
    {#key composeSession}
      <Composer
        {accounts}
        initialAccountId={activeAccount?.id ?? null}
        initialDraft={composeInitial}
        draftId={composeDraftId}
        ondraftchange={() => {
          if (inDraftsFolder) void reloadDrafts();
          else if (activeAccount) void reloadDrafts();
        }}
        onclose={() => {
          composeOpen = false;
          if (activeAccount) void reloadDrafts();
        }}
      />
    {/key}
  {/if}

  {#if accountsOpen}
    <AccountManager
      settings={privacy}
      onsettingschange={(next) => (privacy = next)}
      onclose={() => {
        accountsOpen = false;
        void reloadAccounts().catch((error) => (loadError = describe(error)));
      }}
    />
  {/if}
</div>

<style>
  .app {
    display: grid;
    grid-template-columns: var(--sidebar-w, 232px) var(--list-w, 360px) minmax(0, 1fr);
    grid-template-rows: 52px minmax(0, 1fr);
    height: 100vh;
  }

  .app.resizing {
    cursor: col-resize;
    user-select: none;
  }

  .topbar {
    grid-column: 1 / -1;
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 0 16px;
    background: var(--bg-panel);
    border-bottom: 1px solid var(--border);
  }

  .brand {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 120px;
  }

  .brand-mark {
    display: grid;
    place-items: center;
    width: 24px;
    height: 24px;
    border-radius: 6px;
    background: var(--accent-soft);
    color: var(--accent);
    font-weight: 700;
    font-size: 13px;
  }

  .brand-name {
    font-weight: 600;
    letter-spacing: 0.01em;
  }

  .smtp-test-badge {
    padding: 4px 7px;
    border: 1px solid var(--border);
    border-radius: 5px;
    color: var(--accent);
    font-size: 10px;
    font-weight: 700;
    white-space: nowrap;
  }

  .compose-open {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    flex: none;
    min-height: 32px;
    padding: 6px 14px;
    border-radius: var(--radius);
    background: var(--accent);
    color: #0b0e14;
    font-size: 12.5px;
    font-weight: 600;
    transition: filter 120ms ease-out;
  }

  .compose-open:hover:not(:disabled) {
    filter: brightness(1.08);
  }

  .compose-open:active:not(:disabled) {
    filter: brightness(0.94);
  }

  .compose-open:focus-visible {
    outline: 2px solid var(--text);
    outline-offset: 2px;
  }

  .compose-open:disabled {
    opacity: 0.55;
    cursor: default;
  }

  .status {
    margin-left: auto;
    color: var(--text-dim);
    font-size: 12.5px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .status.error {
    color: var(--danger);
  }

  .probe {
    flex: none;
    min-height: 30px;
    padding: 6px 12px;
    border-radius: var(--radius);
    border: 1px solid var(--border);
    background: var(--bg-elevated);
    font-size: 12.5px;
    transition: background-color 120ms ease-out;
  }

  .probe:hover:not(:disabled) {
    background: var(--bg-hover);
  }

  .probe:active:not(:disabled) {
    background: var(--bg-active);
  }

  .probe:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 1px;
  }

  .probe:disabled {
    color: var(--text-dim);
    cursor: default;
    opacity: 0.7;
  }

  .sidebar {
    position: relative;
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    padding: 14px 10px;
    background: var(--bg);
    border-right: 1px solid var(--border);
  }

  .account {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 8px 14px;
    min-width: 0;
  }

  .avatar {
    display: grid;
    place-items: center;
    width: 32px;
    height: 32px;
    flex: none;
    border-radius: 50%;
    background: var(--bg-elevated);
    border: 1px solid var(--border);
    color: var(--text-muted);
    font-weight: 600;
  }

  .account-text {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }

  .account-name {
    font-weight: 600;
    font-size: 13.5px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .account-email {
    color: var(--text-dim);
    font-size: 12px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .account-switch {
    position: relative;
    min-width: 0;
  }

  .account-trigger {
    width: 100%;
    min-height: 44px;
    padding: 6px 8px;
    margin-bottom: 6px;
    background: transparent;
    border: 1px solid transparent;
    border-radius: var(--radius);
    color: inherit;
    font: inherit;
    text-align: left;
    cursor: pointer;
  }

  .account-trigger:hover {
    background: var(--bg-hover);
  }

  .account-trigger:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: -2px;
  }

  .account-chevron {
    flex: none;
    margin-left: auto;
    color: var(--text-dim);
    transition: transform 120ms ease-out;
  }

  .account-trigger[aria-expanded="true"] .account-chevron {
    transform: rotate(180deg);
  }

  .account-menu {
    position: absolute;
    z-index: 40;
    top: calc(100% - 2px);
    left: 0;
    right: 0;
    min-width: 210px;
    max-height: 320px;
    overflow-y: auto;
    padding: 4px;
    background: var(--bg-elevated);
    border: 1px solid var(--border);
    border-radius: var(--radius);
    box-shadow: 0 10px 28px rgba(0, 0, 0, 0.35);
  }

  .account-option {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    min-height: 44px;
    padding: 6px 8px;
    background: transparent;
    border: none;
    border-radius: calc(var(--radius) - 2px);
    color: var(--text);
    font: inherit;
    text-align: left;
    cursor: pointer;
  }

  .account-option:hover {
    background: var(--bg-hover);
  }

  .account-option:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: -2px;
  }

  .account-option.active {
    background: var(--bg-active);
  }

  .avatar-small {
    width: 28px;
    height: 28px;
    font-size: 12px;
  }

  .account-provider {
    margin-top: 2px;
    color: var(--text-dim);
    font-size: 11px;
  }

  .account-check {
    flex: none;
    margin-left: auto;
    color: var(--accent);
  }

  @media (prefers-reduced-motion: reduce) {
    .account-chevron {
      transition: none;
    }
  }

  .sidebar-label {
    margin: 6px 8px 6px;
    color: var(--text-dim);
    font-size: 11px;
    text-transform: uppercase;
    letter-spacing: 0.06em;
  }

  .folders {
    display: flex;
    flex-direction: column;
    gap: 2px;
    overflow-y: auto;
    min-height: 0;
  }

  .folder-row {
    display: flex;
    align-items: center;
    gap: 2px;
    min-width: 0;
    padding-left: calc(var(--depth, 0) * 14px);
  }

  .folder-toggle,
  .folder-toggle-spacer {
    flex: none;
    display: grid;
    place-items: center;
    width: 22px;
    height: 28px;
    color: var(--text-dim);
    border-radius: 4px;
  }

  .folder-toggle:hover {
    background: var(--bg-hover);
    color: var(--text);
  }

  .folder-toggle:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: -2px;
  }

  .chevron {
    transition: transform 120ms ease-out;
  }

  .chevron.collapsed {
    transform: rotate(-90deg);
  }

  .folder {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    flex: 1 1 auto;
    min-width: 0;
    min-height: 28px;
    padding: 6px 10px;
    border-radius: var(--radius);
    color: var(--text-muted);
    font-size: 13.5px;
    text-align: left;
    transition: background-color 120ms ease-out, color 120ms ease-out;
  }

  .folder:hover {
    background: var(--bg-hover);
    color: var(--text);
  }

  .folder:active {
    background: var(--bg-active);
  }

  .folder:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: -2px;
  }

  .folder.active {
    background: var(--accent-soft);
    color: var(--text);
  }

  .folder-name {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .folder-group {
    font-weight: 600;
  }

  .badge {
    min-width: 18px;
    padding: 0 6px;
    border-radius: 999px;
    background: var(--accent);
    color: #0b0e14;
    font-size: 11px;
    font-weight: 700;
    text-align: center;
    font-variant-numeric: tabular-nums;
  }

  .sidebar-footer {
    margin-top: auto;
    padding: 12px 8px 2px;
    color: var(--text-dim);
    font-size: 11.5px;
  }

  /* Разделитель лежит на границе своей колонки: тянется на всю высоту панели и
     не зависит от строки спайка. */
  .col-resizer {
    position: absolute;
    top: 0;
    right: -5px;
    bottom: 0;
    width: 10px;
    cursor: col-resize;
    touch-action: none;
    z-index: 6;
    background: transparent;
  }

  .col-resizer::after {
    content: "";
    position: absolute;
    top: 0;
    bottom: 0;
    left: 4px;
    width: 2px;
    background: transparent;
    transition: background-color 120ms ease-out;
  }

  .col-resizer:hover::after,
  .col-resizer:focus-visible::after,
  .app.resizing .col-resizer:active::after {
    background: var(--accent);
  }

  .col-resizer:focus-visible {
    outline: none;
  }

  .fatal {
    grid-column: 2 / -1;
    padding: 32px;
    color: var(--text-muted);
  }

  .fatal h2 {
    margin: 0 0 8px;
    color: var(--text);
    font-size: 16px;
  }

  .list-column {
    position: relative;
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    background: var(--bg-panel);
    border-right: 1px solid var(--border);
  }

  .list-column :global(.list) {
    flex: 1 1 auto;
    min-height: 0;
    border-right: none;
  }

  .newsletter-banner {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 10px;
    padding: 10px 12px;
    border-bottom: 1px solid var(--border);
    font-size: 13px;
  }

  .newsletter-banner-text {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
    overflow-wrap: anywhere;
  }

  .newsletter-banner-text span {
    color: var(--text-dim);
    font-size: 12.5px;
  }

  .list-toolbar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    padding: 8px 10px;
    border-bottom: 1px solid var(--border);
  }

  .bulk-bar,
  .bulk-confirm {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    padding: 8px 10px;
    border-bottom: 1px solid var(--border);
    background: var(--accent-soft, transparent);
    font-size: 12.5px;
  }

  .list-stats {
    margin: 0;
    padding: 6px 12px;
    font-size: 12px;
    color: var(--text-dim);
    border-bottom: 1px solid var(--border);
    font-variant-numeric: tabular-nums;
  }

  .bulk-count {
    font-weight: 600;
  }

  .bulk-hint {
    color: var(--text-dim);
    font-size: 12px;
    overflow-wrap: anywhere;
  }

  .probe.danger {
    border-color: var(--danger);
    color: var(--danger);
  }

  .sync-status {
    margin: 0;
    padding: 6px 12px;
    color: var(--text-dim);
    font-size: 12px;
    border-bottom: 1px solid var(--border);
    overflow-wrap: anywhere;
  }

  .sync-status.error {
    color: var(--danger);
  }

  .sync-failures {
    margin: 0;
    padding: 8px 12px 8px 28px;
    color: var(--danger);
    font-size: 12px;
    border-bottom: 1px solid var(--border);
    overflow-wrap: anywhere;
  }

  .list-error {
    margin: 0;
    padding: 8px 12px;
    color: var(--danger);
    font-size: 12.5px;
    border-bottom: 1px solid var(--border);
    overflow-wrap: anywhere;
  }

  .list-loading {
    margin: 0;
    padding: 14px 16px;
    color: var(--text-dim);
    font-size: 13px;
  }

  .sidebar-note {
    margin: 8px;
    color: var(--text-dim);
    font-size: 12.5px;
    line-height: 1.4;
  }

  @media (prefers-reduced-motion: reduce) {
    .probe,
    .folder,
    .chevron,
    .col-resizer::after {
      transition: none;
    }
  }
</style>
