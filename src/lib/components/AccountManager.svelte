<script lang="ts">
  import { onMount } from "svelte";
  import { listen, type UnlistenFn } from "@tauri-apps/api/event";

  import {
    addImapAccount,
    cancelGoogleLogin,
    deleteAccount,
    getGoogleOAuthConfig,
    listAccounts,
    startGoogleLogin,
    startGoogleGmailConsent,
    startGoogleGmailWriteConsent,
    syncGmailAccount,
    refreshGmailLabels,
    listBlockedSenders,
    refreshAccountMailboxes,
    sendTestNotification,
    setAppSettings,
    setSmtpSettings,
    unblockSender,
    verifyImapAccount,
    verifySmtpSettings,
  } from "../api";
  import { t } from "../i18n";
  import { DEFAULT_APP_SETTINGS, normalizeAppSettings } from "../privacySettings";
  import {
    canSendTestNotification,
    runTestNotification,
    type TestNotificationState,
  } from "../testNotification";
  import { folderLabel } from "../folderTree";
  import { formatFullDate } from "../format";
  import {
    applyGoogleLoginCancelError,
    applyGoogleLoginCancelResult,
    applyGoogleLoginEvent,
    applyGoogleLoginStarted,
    applyGoogleLoginStartError,
    beginGoogleLoginStart,
    canStartGoogleLogin,
    initialGoogleLoginState,
    parseGoogleLoginFinished,
    type GoogleLoginState,
  } from "../googleLogin";
  import type {
    AccountAddInput,
    AccountView,
    AppSettings,
    BlockedSenderView,
    GoogleOAuthConfig,
    ImapSecurity,
    SmtpSettingsInput,
    VerifiedMailbox,
  } from "../types";

  let {
    onclose,
    settings = DEFAULT_APP_SETTINGS,
    onsettingschange,
  }: {
    onclose: () => void;
    settings?: AppSettings;
    onsettingschange?: (settings: AppSettings) => void;
  } = $props();

  let settingsBusy = $state(false);
  let settingsError = $state<string | null>(null);
  let settingsSaved = $state(false);
  let testNotify = $state<TestNotificationState>({ status: "idle" });

  async function onTestNotification() {
    if (!canSendTestNotification(testNotify)) return;
    testNotify = { status: "sending" };
    testNotify = await runTestNotification(sendTestNotification, errorText);
  }

  async function updatePrivacy(patch: Partial<AppSettings>) {
    if (settingsBusy) return;
    settingsBusy = true;
    settingsError = null;
    settingsSaved = false;
    try {
      const saved = normalizeAppSettings(await setAppSettings({ ...settings, ...patch }));
      onsettingschange?.(saved);
      settingsSaved = true;
    } catch (error) {
      settingsError = errorText(error);
    } finally {
      settingsBusy = false;
    }
  }

  let accounts = $state<AccountView[]>([]);
  let loading = $state(true);
  let loadError = $state<string | null>(null);

  let form = $state<AccountAddInput>({
    displayName: "",
    email: "",
    imapHost: "",
    imapPort: 993,
    imapSecurity: "tls",
    username: "",
    password: "",
  });
  let fieldErrors = $state<Partial<Record<keyof AccountAddInput, string>>>({});
  let verifying = $state(false);
  let saving = $state(false);
  let busyAccountId = $state<string | null>(null);
  let gmailBusyAccountId = $state<string | null>(null);
  let gmailScopeAccountId = $state<string | null>(null);
  let gmailFeedback = $state<{ kind: "ok" | "error"; text: string } | null>(null);
  let confirmDeleteId = $state<string | null>(null);
  let verified = $state<VerifiedMailbox[] | null>(null);
  let feedback = $state<{ kind: "ok" | "error"; text: string } | null>(null);

  let googleConfig = $state<GoogleOAuthConfig | null>(null);
  let googleConfigError = $state<string | null>(null);
  let googleLogin = $state<GoogleLoginState>(initialGoogleLoginState());
  let googleCancelling = $state(false);

  async function loadGoogleConfig() {
    googleConfigError = null;
    try {
      googleConfig = await getGoogleOAuthConfig();
    } catch (error) {
      googleConfigError = t("accounts.googleLoadError", { error: errorText(error) });
    }
  }

  async function onStartGoogleLogin() {
    if (!canStartGoogleLogin(googleLogin, false)) return;
    googleLogin = beginGoogleLoginStart();
    try {
      const started = await startGoogleLogin();
      googleLogin = applyGoogleLoginStarted(googleLogin, started, t("common.unknownError"));
    } catch (error) {
      googleLogin = applyGoogleLoginStartError(
        googleLogin,
        errorText(error),
        t("common.unknownError"),
      );
    }
  }

  async function onCancelGoogleLogin() {
    if (googleLogin.status !== "waiting" || googleCancelling) return;
    const attemptId = googleLogin.attemptId;
    googleCancelling = true;
    try {
      const cancelled = await cancelGoogleLogin(attemptId);
      googleLogin = applyGoogleLoginCancelResult(googleLogin, attemptId, cancelled);
    } catch (error) {
      googleLogin = applyGoogleLoginCancelError(
        googleLogin,
        attemptId,
        errorText(error),
        t("common.unknownError"),
      );
    } finally {
      googleCancelling = false;
    }
  }

  let smtpEditingId = $state<string | null>(null);
  let smtpForm = $state<SmtpSettingsInput>({
    host: "",
    port: 465,
    security: "tls",
    username: "",
    password: "",
  });
  let smtpErrors = $state<Partial<Record<"host" | "port" | "username" | "password", string>>>({});
  let smtpBusy = $state<"save" | "verify" | null>(null);
  let smtpFeedback = $state<{ kind: "ok" | "error"; text: string } | null>(null);

  type BlockedListState = {
    status: "loading" | "ready" | "error";
    items: BlockedSenderView[];
    error?: string;
  };
  let blockedStates = $state<Record<string, BlockedListState>>({});
  let blockedSeq = new Map<string, number>();
  let unblockingEmail = $state<string | null>(null);
  let confirmUnblockEmail = $state<string | null>(null);
  let blockedNotice = $state<{ kind: "ok" | "error"; text: string } | null>(null);

  let closeButton = $state<HTMLButtonElement | null>(null);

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

  async function load() {
    loading = true;
    loadError = null;
    try {
      accounts = await listAccounts();
      for (const account of accounts) {
        void loadBlocked(account.id);
      }
    } catch (error) {
      loadError = errorText(error);
    } finally {
      loading = false;
    }
  }

  async function loadBlocked(accountId: string): Promise<void> {
    const seq = (blockedSeq.get(accountId) ?? 0) + 1;
    blockedSeq.set(accountId, seq);
    const previous = blockedStates[accountId];
    blockedStates = {
      ...blockedStates,
      [accountId]: { status: "loading", items: previous?.items ?? [] },
    };
    try {
      const items = await listBlockedSenders(accountId);
      if (blockedSeq.get(accountId) !== seq) return;
      blockedStates = { ...blockedStates, [accountId]: { status: "ready", items } };
    } catch (error) {
      if (blockedSeq.get(accountId) !== seq) return;
      blockedStates = {
        ...blockedStates,
        [accountId]: { status: "error", items: [], error: errorText(error) },
      };
    }
  }

  async function onUnblock(accountId: string, email: string) {
    if (unblockingEmail !== null) return;
    unblockingEmail = email;
    blockedNotice = null;
    try {
      await unblockSender(accountId, email);
      confirmUnblockEmail = null;
      await loadBlocked(accountId);
      blockedNotice = { kind: "ok", text: t("accounts.blockedUnblocked", { email }) };
    } catch (error) {
      blockedNotice = {
        kind: "error",
        text: t("accounts.blockedUnblockError", { error: errorText(error) }),
      };
    } finally {
      unblockingEmail = null;
    }
  }

  function setSecurity(security: ImapSecurity) {
    form.imapSecurity = security;
    // Подменяем порт только пока пользователь не ввёл свой.
    if (form.imapPort === 993 || form.imapPort === 143) {
      form.imapPort = security === "tls" ? 993 : 143;
    }
  }

  function validate(): boolean {
    const errors: Partial<Record<keyof AccountAddInput, string>> = {};
    const email = form.email.trim();
    if (!/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(email)) {
      errors.email = t("accounts.emailInvalid");
    }
    const host = form.imapHost.trim();
    if (!host || /\s|@|[\\/]/.test(host)) {
      errors.imapHost = t("accounts.hostInvalid");
    }
    if (!Number.isInteger(form.imapPort) || form.imapPort < 1 || form.imapPort > 65535) {
      errors.imapPort = t("accounts.portInvalid");
    }
    if (!form.username.trim()) {
      errors.username = t("accounts.usernameInvalid");
    }
    if (!form.password) {
      errors.password = t("accounts.passwordInvalid");
    }
    fieldErrors = errors;
    return Object.keys(errors).length === 0;
  }

  async function onVerify(event: SubmitEvent) {
    event.preventDefault();
    if (!validate()) return;
    verifying = true;
    feedback = null;
    verified = null;
    try {
      verified = await verifyImapAccount(form);
      feedback = {
        kind: "ok",
        text: t("accounts.verifyOk", { count: verified.length }),
      };
    } catch (error) {
      feedback = { kind: "error", text: errorText(error) };
    } finally {
      verifying = false;
    }
  }

  async function onAdd() {
    if (!validate()) return;
    saving = true;
    feedback = null;
    try {
      const added = await addImapAccount(form);
      form.password = "";
      verified = null;
      await load();
      feedback = {
        kind: "ok",
        text: t("accounts.added", { email: added.email, count: added.mailboxes.length }),
      };
    } catch (error) {
      feedback = { kind: "error", text: errorText(error) };
    } finally {
      saving = false;
    }
  }

  async function onRefresh(id: string) {
    busyAccountId = id;
    feedback = null;
    try {
      const updated = await refreshAccountMailboxes(id);
      await load();
      feedback = {
        kind: "ok",
        text: t("accounts.refreshed", { email: updated.email, count: updated.mailboxes.length }),
      };
    } catch (error) {
      feedback = { kind: "error", text: errorText(error) };
    } finally {
      busyAccountId = null;
    }
  }

  function errorCode(error: unknown): string | null {
    if (
      typeof error === "object" &&
      error !== null &&
      "code" in error &&
      typeof (error as { code: unknown }).code === "string"
    ) {
      return (error as { code: string }).code;
    }
    return null;
  }

  async function onSyncGmail(account: AccountView) {
    gmailBusyAccountId = account.id;
    gmailFeedback = null;
    gmailScopeAccountId = null;
    try {
      const summary = await syncGmailAccount(account.id);
      gmailFeedback = {
        kind: "ok",
        text:
          summary.mode === "history"
            ? t("accounts.gmailSyncedHistory", {
                email: account.email,
                added: summary.added,
                updated: summary.updated,
              })
            : t("accounts.gmailSyncedFull", {
                email: account.email,
                added: summary.added,
              }),
      };
    } catch (error) {
      if (errorCode(error) === "oauth_gmail_scope_required") {
        gmailScopeAccountId = account.id;
        gmailFeedback = { kind: "error", text: t("accounts.gmailScopeRequired") };
      } else {
        gmailFeedback = {
          kind: "error",
          text: t("accounts.gmailSyncError", { error: errorText(error) }),
        };
      }
    } finally {
      gmailBusyAccountId = null;
    }
  }

  async function onRefreshGmailLabels(account: AccountView) {
    gmailBusyAccountId = account.id;
    gmailFeedback = null;
    gmailScopeAccountId = null;
    try {
      const labels = await refreshGmailLabels(account.id);
      await load();
      gmailFeedback = {
        kind: "ok",
        text: t("accounts.gmailLabelsRefreshed", {
          email: account.email,
          count: labels.length,
        }),
      };
    } catch (error) {
      if (errorCode(error) === "oauth_gmail_scope_required") {
        gmailScopeAccountId = account.id;
        gmailFeedback = { kind: "error", text: t("accounts.gmailScopeRequired") };
      } else {
        gmailFeedback = {
          kind: "error",
          text: t("accounts.gmailSyncError", { error: errorText(error) }),
        };
      }
    } finally {
      gmailBusyAccountId = null;
    }
  }

  async function onGrantGmail(account: AccountView) {
    if (!canStartGoogleLogin(googleLogin, false)) return;
    gmailFeedback = null;
    googleLogin = beginGoogleLoginStart();
    try {
      const started = await startGoogleGmailConsent(account.id);
      googleLogin = applyGoogleLoginStarted(googleLogin, started, t("common.unknownError"));
    } catch (error) {
      googleLogin = applyGoogleLoginStartError(
        googleLogin,
        errorText(error),
        t("common.unknownError"),
      );
    }
  }

  async function onEnableGmailWrite(account: AccountView) {
    if (!canStartGoogleLogin(googleLogin, false)) return;
    gmailFeedback = null;
    googleLogin = beginGoogleLoginStart();
    try {
      const started = await startGoogleGmailWriteConsent(account.id);
      googleLogin = applyGoogleLoginStarted(googleLogin, started, t("common.unknownError"));
    } catch (error) {
      googleLogin = applyGoogleLoginStartError(googleLogin, errorText(error), t("common.unknownError"));
    }
  }

  async function onDelete(id: string) {
    busyAccountId = id;
    feedback = null;
    try {
      await deleteAccount(id);
      confirmDeleteId = null;
      await load();
      feedback = { kind: "ok", text: t("accounts.deleted") };
    } catch (error) {
      feedback = { kind: "error", text: errorText(error) };
    } finally {
      busyAccountId = null;
    }
  }

  function toggleSmtp(account: AccountView) {
    if (smtpEditingId === account.id) {
      smtpEditingId = null;
      return;
    }
    smtpEditingId = account.id;
    smtpErrors = {};
    smtpFeedback = null;
    smtpForm = {
      host: account.smtp?.host ?? "",
      port: account.smtp?.port ?? 465,
      security: account.smtp?.security ?? "tls",
      username: account.smtp?.username ?? account.username,
      password: "",
    };
  }

  function setSmtpSecurity(security: ImapSecurity) {
    smtpForm.security = security;
    if (smtpForm.port === 465 || smtpForm.port === 587) {
      smtpForm.port = security === "tls" ? 465 : 587;
    }
  }

  function validateSmtp(account: AccountView): boolean {
    const errors: Partial<Record<"host" | "port" | "username" | "password", string>> = {};
    const host = smtpForm.host.trim();
    if (!host || /\s|@|[\\/]/.test(host)) {
      errors.host = t("accounts.smtpHostInvalid");
    }
    if (!Number.isInteger(smtpForm.port) || smtpForm.port < 1 || smtpForm.port > 65535) {
      errors.port = t("accounts.smtpPortInvalid");
    }
    if (!smtpForm.username.trim()) {
      errors.username = t("accounts.smtpUsernameInvalid");
    }
    if (!smtpForm.password && !account.smtp?.hasPassword) {
      errors.password = t("accounts.smtpPasswordRequired");
    }
    smtpErrors = errors;
    return Object.keys(errors).length === 0;
  }

  async function onSmtpSave(account: AccountView) {
    if (!validateSmtp(account)) return;
    smtpBusy = "save";
    smtpFeedback = null;
    try {
      const updated = await setSmtpSettings(account.id, {
        ...smtpForm,
        host: smtpForm.host.trim(),
        username: smtpForm.username.trim(),
      });
      smtpForm.password = "";
      await load();
      smtpFeedback = { kind: "ok", text: t("accounts.smtpSaved", { host: updated.smtp?.host ?? "" }) };
    } catch (error) {
      smtpFeedback = { kind: "error", text: errorText(error) };
    } finally {
      smtpBusy = null;
    }
  }

  async function onSmtpVerify(account: AccountView) {
    smtpBusy = "verify";
    smtpFeedback = null;
    try {
      await verifySmtpSettings(account.id);
      smtpFeedback = { kind: "ok", text: t("accounts.smtpVerifyOk") };
    } catch (error) {
      smtpFeedback = { kind: "error", text: errorText(error) };
    } finally {
      smtpBusy = null;
    }
  }

  function onKeydown(event: KeyboardEvent) {
    if (event.key === "Escape") onclose();
  }

  onMount(() => {
    closeButton?.focus();
    void load();
    void loadGoogleConfig();
    let unlisten: UnlistenFn | null = null;
    let disposed = false;
    void listen<unknown>("google-login-finished", (event) => {
      const parsed = parseGoogleLoginFinished(event.payload);
      if (!parsed) return;
      const next = applyGoogleLoginEvent(
        googleLogin,
        parsed,
        t("common.unknownError"),
      );
      if (next === googleLogin) return;
      googleLogin = next;
      if (next.status === "connected") {
        gmailScopeAccountId = null;
        void load();
      }
    }).then((stop) => {
      if (disposed) stop();
      else unlisten = stop;
    });
    return () => {
      disposed = true;
      unlisten?.();
      if (googleLogin.status === "waiting") {
        void cancelGoogleLogin(googleLogin.attemptId);
      }
    };
  });
</script>

<svelte:window onkeydown={onKeydown} />

<div class="backdrop">
  <div class="panel" role="dialog" aria-modal="true" aria-labelledby="accounts-title">
    <header class="head">
      <h2 id="accounts-title">{t("accounts.title")}</h2>
      <button
        bind:this={closeButton}
        class="close"
        onclick={onclose}
        aria-label={t("accounts.closeAria")}
      >
        {t("common.close")}
      </button>
    </header>

    <div class="content">
    {#if feedback}
      <p class="feedback" class:ok={feedback.kind === "ok"} class:err={feedback.kind === "error"} role={feedback.kind === "error" ? "alert" : "status"}>
        {feedback.text}
      </p>
    {/if}

    <section class="privacy" aria-labelledby="privacy-title">
      <h3 id="privacy-title">{t("privacy.title")}</h3>
      <div class="privacy-rows">
        <article class="privacy-row-item">
          <div class="privacy-copy">
            <h4 class="privacy-card-title">{t("privacy.oneClickCardTitle")}</h4>
            <p class="privacy-hint">{t("privacy.oneClickHint")}</p>
          </div>
          <div class="privacy-control">
            <label class="privacy-switch">
              <span class="privacy-label">{t("privacy.oneClickLabel")}</span>
              <input
                type="checkbox"
                checked={settings.one_click_confirm}
                disabled={settingsBusy}
                onchange={(event) =>
                  void updatePrivacy({
                    one_click_confirm: (event.currentTarget as HTMLInputElement).checked,
                  })}
              />
            </label>
          </div>
        </article>
        <article class="privacy-row-item">
          <div class="privacy-copy">
            <h4 class="privacy-card-title">{t("privacy.imagesTitle")}</h4>
            <p class="privacy-warning">{t("privacy.imagesWarning")}</p>
            <p class="privacy-cid">{t("privacy.imagesCidNote")}</p>
          </div>
          <div class="privacy-control">
            <fieldset class="privacy-fieldset" disabled={settingsBusy}>
              <legend class="privacy-legend">{t("privacy.imagesTitle")}</legend>
              <div class="privacy-options">
                <label class="privacy-option">
                  <input
                    type="radio"
                    name="remote-images"
                    value="ask"
                    checked={!settings.auto_load_images}
                    onchange={() => void updatePrivacy({ auto_load_images: false })}
                  />
                  <span>{t("privacy.imagesAsk")}</span>
                </label>
                <label class="privacy-option">
                  <input
                    type="radio"
                    name="remote-images"
                    value="auto"
                    checked={settings.auto_load_images}
                    onchange={() => void updatePrivacy({ auto_load_images: true })}
                  />
                  <span>{t("privacy.imagesAuto")}</span>
                </label>
              </div>
            </fieldset>
          </div>
        </article>
        <article class="privacy-row-item">
          <div class="privacy-copy">
            <h4 class="privacy-card-title">{t("privacy.notifyCardTitle")}</h4>
            <p class="privacy-hint">{t("privacy.notifyHint")}</p>
            <p class="privacy-cid">{t("privacy.notifyWarning")}</p>
          </div>
          <div class="privacy-control">
            <label class="privacy-switch">
              <span class="privacy-label">{t("privacy.notifyLabel")}</span>
              <input
                type="checkbox"
                checked={settings.notify_new_mail}
                disabled={settingsBusy}
                onchange={(event) =>
                  void updatePrivacy({
                    notify_new_mail: (event.currentTarget as HTMLInputElement).checked,
                  })}
              />
            </label>
            <div class="privacy-test">
              <span class="privacy-test-label">{t("privacy.notifyTestLabel")}</span>
              <button
                type="button"
                class="small primary privacy-test-button"
                disabled={testNotify.status === "sending"}
                onclick={() => void onTestNotification()}
              >
                {testNotify.status === "sending"
                  ? t("privacy.notifyTestSending")
                  : t("privacy.notifyTestButton")}
              </button>
              <p class="privacy-hint">{t("privacy.notifyTestHint")}</p>
              {#if testNotify.status === "ok"}
                <p class="privacy-status" role="status">{t("privacy.notifyTestSent")}</p>
              {:else if testNotify.status === "error"}
                <p class="privacy-status err" role="alert">
                  {t("privacy.notifyTestError", { error: testNotify.error })}
                </p>
              {/if}
            </div>
          </div>
        </article>
      </div>
      <div class="privacy-foot">
        {#if settingsBusy}
          <span class="privacy-status" role="status">{t("privacy.saving")}</span>
        {/if}
        {#if settingsError}
          <span class="privacy-status err" role="alert">
            {t("privacy.saveError", { error: settingsError })}
          </span>
        {/if}
        {#if settingsSaved && !settingsBusy && !settingsError}
          <span class="privacy-status" role="status">{t("privacy.saved")}</span>
        {/if}
      </div>
    </section>

    <div class="body">
      <section class="list" aria-label={t("accounts.listAria")}>
        <div class="list-head">
          <h3>{t("accounts.listTitle")}</h3>
          <button
            type="button"
            class="small primary"
            disabled={!googleConfig?.configured || !canStartGoogleLogin(googleLogin, false)}
            title={googleConfig?.configured
              ? t("accounts.googleAddHint")
              : t("accounts.googleNotConfigured")}
            onclick={() => void onStartGoogleLogin()}
          >
            {t("accounts.googleAdd")}
          </button>
        </div>
        {#if googleConfigError && !googleConfig}
          <p class="google-status err" role="alert">{googleConfigError}</p>
        {:else if !googleConfig}
          <p class="google-status" role="status">{t("accounts.googleLoading")}</p>
        {:else}
          {#if !googleConfig.configured}
            <p class="google-status err" role="alert">{t("accounts.googleNotConfigured")}</p>
          {/if}
          {#if googleLogin.status === "starting"}
            <p class="google-status" role="status">{t("accounts.googleStarting")}</p>
          {/if}
          {#if googleLogin.status === "waiting"}
            <div class="google-waiting">
              <p class="google-status" role="status">{t("accounts.googleWaiting")}</p>
              <button
                type="button"
                class="small danger"
                disabled={googleCancelling}
                onclick={() => void onCancelGoogleLogin()}
              >
                {googleCancelling
                  ? t("accounts.googleCancelling")
                  : t("accounts.googleCancel")}
              </button>
            </div>
          {:else if googleLogin.status === "connected"}
            <p class="google-status ok" role="status">
              {t("accounts.googleConnected", { email: googleLogin.email })}
            </p>
          {:else if googleLogin.status === "cancelled"}
            <p class="google-status" role="status">{t("accounts.googleCancelled")}</p>
          {:else if googleLogin.status === "error"}
            <p class="google-status err" role="alert">
              {t("accounts.googleError", { error: googleLogin.message })}
            </p>
          {/if}
        {/if}
        {#if gmailFeedback}
          <p
            class:err={gmailFeedback.kind === "error"}
            role={gmailFeedback.kind === "error" ? "alert" : "status"}
          >
            {gmailFeedback.text}
          </p>
        {/if}
        {#if loading}
          <p class="muted" role="status">{t("accounts.loading")}</p>
        {:else if loadError}
          <p class="muted" role="alert">
            {t("accounts.loadError", { error: loadError })}
            <button class="link" onclick={load}>{t("common.retry")}</button>
          </p>
        {:else if accounts.length === 0}
          <p class="muted">{t("accounts.empty")}</p>
        {:else}
          {#each accounts as account (account.id)}
            <article class="account">
              <header class="account-head">
                <div class="account-id">
                  <span class="account-name">{account.displayName ?? account.email}</span>
                  <span class="account-email">
                    {#if account.authKind === "oauth2"}
                      {t("accounts.googleAccountLabel")}
                    {:else}
                      {account.imapHost}:{account.imapPort}
                      ({account.imapSecurity === "tls" ? "TLS" : "STARTTLS"})
                    {/if}
                  </span>
                </div>
                <div class="account-actions">
                  {#if account.authKind !== "oauth2"}
                    <button
                      class="small"
                      aria-expanded={smtpEditingId === account.id}
                      disabled={busyAccountId !== null}
                      onclick={() => toggleSmtp(account)}
                    >
                      {t("accounts.smtpButton")}
                    </button>
                    <button
                      class="small"
                      disabled={busyAccountId !== null}
                      onclick={() => onRefresh(account.id)}
                    >
                      {t("accounts.refreshFolders")}
                    </button>
                  {:else}
                    {@const gmailReadPending =
                      account.backend === "gmail_rest" &&
                      (account.gmailPermission === "unknown" || gmailScopeAccountId === account.id)}
                    <button
                      class="small"
                      disabled={gmailBusyAccountId !== null ||
                        googleLogin.status === "waiting" ||
                        gmailReadPending}
                      onclick={() => void onSyncGmail(account)}
                    >
                      {gmailBusyAccountId === account.id
                        ? t("accounts.gmailSyncing")
                        : t("accounts.gmailSync")}
                    </button>
                    <button
                      class="small"
                      disabled={gmailBusyAccountId !== null ||
                        googleLogin.status === "waiting" ||
                        gmailReadPending}
                      onclick={() => void onRefreshGmailLabels(account)}
                    >
                      {t("accounts.gmailRefreshLabels")}
                    </button>
                    {#if account.backend === "gmail_rest"}
                      {#if account.gmailPermission === "read_write"}
                        <span class="account-email">{t("accounts.gmailWriteConfirmed")}</span>
                      {:else if account.gmailPermission === "read_only"}
                        <button
                          class="small"
                          disabled={gmailBusyAccountId !== null || googleLogin.status === "waiting" || googleLogin.status === "starting"}
                          title="Google попросит разрешить изменение почты. Существующий аккаунт и письма сохранятся."
                          onclick={() => void onEnableGmailWrite(account)}
                        >
                          {t("accounts.gmailWriteGrant")}
                        </button>
                      {/if}
                    {/if}
                  {/if}
                  <button
                    class="small danger"
                    disabled={busyAccountId !== null}
                    onclick={() => (confirmDeleteId = account.id)}
                  >
                    {t("common.delete")}
                  </button>
                </div>
              </header>

              {#if account.authKind === "oauth2" && (account.gmailPermission === "unknown" || gmailScopeAccountId === account.id)}
                <div class="gmail-consent">
                  <p class="smtp-status missing">{t("accounts.gmailScopeRequired")}</p>
                  <button
                    type="button"
                    class="small"
                    disabled={googleLogin.status === "waiting"}
                    onclick={() => void onGrantGmail(account)}
                  >
                    {t("accounts.gmailGrant")}
                  </button>
                </div>
              {/if}

              {#if account.authKind !== "oauth2"}
                <p class="smtp-status" class:missing={!account.smtp}>
                  {#if account.smtp}
                    {t("accounts.smtpConfigured", {
                      host: account.smtp.host,
                      port: account.smtp.port,
                      security: account.smtp.security === "tls" ? "TLS" : "STARTTLS",
                      username: account.smtp.username,
                    })}
                  {:else}
                    {t("accounts.smtpNotConfigured")}
                  {/if}
                </p>
              {/if}

              {#if smtpEditingId === account.id}
                <form
                  class="smtp-form"
                  aria-label={t("accounts.smtpFormAria", { email: account.email })}
                  onsubmit={(event) => {
                    event.preventDefault();
                    void onSmtpSave(account);
                  }}
                >
                  <div class="smtp-grid">
                    <label>
                      {t("accounts.smtpHost")}
                      <input
                        type="text"
                        autocomplete="off"
                        placeholder="smtp.mail.ru"
                        bind:value={smtpForm.host}
                        aria-invalid={smtpErrors.host ? "true" : undefined}
                      />
                      {#if smtpErrors.host}<span class="field-error">{smtpErrors.host}</span>{/if}
                    </label>
                    <label>
                      {t("accounts.smtpPort")}
                      <input
                        type="number"
                        min="1"
                        max="65535"
                        bind:value={smtpForm.port}
                        aria-invalid={smtpErrors.port ? "true" : undefined}
                      />
                      {#if smtpErrors.port}<span class="field-error">{smtpErrors.port}</span>{/if}
                    </label>
                  </div>
                  <fieldset class="smtp-security">
                    <legend>{t("accounts.smtpSecurity")}</legend>
                    <label class="radio">
                      <input
                        type="radio"
                        name="smtp-security-{account.id}"
                        value="tls"
                        checked={smtpForm.security === "tls"}
                        onchange={() => setSmtpSecurity("tls")}
                      />
                      TLS (465)
                    </label>
                    <label class="radio">
                      <input
                        type="radio"
                        name="smtp-security-{account.id}"
                        value="starttls"
                        checked={smtpForm.security === "starttls"}
                        onchange={() => setSmtpSecurity("starttls")}
                      />
                      STARTTLS (587)
                    </label>
                  </fieldset>
                  <label>
                    {t("accounts.smtpUsername")}
                    <input
                      type="text"
                      autocomplete="off"
                      bind:value={smtpForm.username}
                      aria-invalid={smtpErrors.username ? "true" : undefined}
                    />
                    {#if smtpErrors.username}<span class="field-error">{smtpErrors.username}</span>{/if}
                  </label>
                  <label>
                    {t("accounts.smtpPassword")}
                    <input
                      type="password"
                      autocomplete="new-password"
                      placeholder={account.smtp?.hasPassword
                        ? t("accounts.smtpPasswordKeep")
                        : t("accounts.smtpPasswordPlaceholder")}
                      bind:value={smtpForm.password}
                      aria-invalid={smtpErrors.password ? "true" : undefined}
                    />
                    {#if smtpErrors.password}<span class="field-error">{smtpErrors.password}</span>{/if}
                  </label>
                  <div class="smtp-actions">
                    <button class="small primary" type="submit" disabled={smtpBusy !== null}>
                      {smtpBusy === "save" ? t("common.saving") : t("accounts.smtpSave")}
                    </button>
                    <button
                      class="small"
                      type="button"
                      disabled={smtpBusy !== null || !account.smtp}
                      onclick={() => onSmtpVerify(account)}
                    >
                      {smtpBusy === "verify" ? t("accounts.smtpVerifying") : t("accounts.smtpVerify")}
                    </button>
                  </div>
                  {#if smtpFeedback}
                    <p class="smtp-feedback" class:ok={smtpFeedback.kind === "ok"} role={smtpFeedback.kind === "error" ? "alert" : "status"}>
                      {smtpFeedback.text}
                    </p>
                  {/if}
                </form>
              {/if}

              {#if confirmDeleteId === account.id}
                <div class="confirm" role="alertdialog" aria-label={t("accounts.deleteConfirmAria")}>
                  <span>{t("accounts.deleteConfirm", { email: account.email })}</span>
                  <div class="confirm-actions">
                    <button
                      class="small danger"
                      disabled={busyAccountId !== null}
                      onclick={() => onDelete(account.id)}
                    >
                      {busyAccountId === account.id ? t("common.deleting") : t("common.delete")}
                    </button>
                    <button class="small" onclick={() => (confirmDeleteId = null)}>{t("common.cancel")}</button>
                  </div>
                </div>
              {/if}

              <section
                  id="blocked-{account.id}"
                  class="blocked"
                  aria-label={t("accounts.blockedAria", { email: account.email })}
                >
                  <div class="blocked-head">
                    <h4>{t("accounts.blockedTitle")}</h4>
                    <button
                      class="small"
                      type="button"
                      disabled={blockedStates[account.id]?.status === "loading"}
                      onclick={() => void loadBlocked(account.id)}
                    >
                      {t("accounts.blockedRefresh")}
                    </button>
                  </div>
                  <p class="blocked-hint">{t("accounts.blockedHint")}</p>
                  {#if !blockedStates[account.id] || blockedStates[account.id].status === "loading"}
                    <p class="blocked-note" role="status">{t("accounts.blockedLoading")}</p>
                  {:else if blockedStates[account.id].status === "error"}
                    <p class="blocked-note error" role="alert">
                      {t("accounts.blockedLoadError", { error: blockedStates[account.id].error ?? t("common.unknownError") })}
                    </p>
                  {:else if blockedStates[account.id].items.length === 0}
                    <p class="blocked-note">{t("accounts.blockedEmpty")}</p>
                  {:else}
                    <ul class="blocked-list">
                      {#each blockedStates[account.id].items as item (item.email)}
                        <li class="blocked-item">
                          <span class="blocked-info">
                            <span class="blocked-email" title={item.email}>{item.email}</span>
                            <span class="blocked-date">
                              {t("accounts.blockedSince", { date: formatFullDate(item.created_at) })}
                            </span>
                          </span>
                          {#if confirmUnblockEmail === item.email}
                            <div
                              class="confirm blocked-confirm"
                              role="alertdialog"
                              aria-label={t("accounts.blockedConfirmAria")}
                            >
                              <span>{t("accounts.blockedConfirm", { email: item.email })}</span>
                              <div class="confirm-actions">
                                <button
                                  class="small primary"
                                  type="button"
                                  disabled={unblockingEmail !== null}
                                  onclick={() => void onUnblock(account.id, item.email)}
                                >
                                  {unblockingEmail === item.email
                                    ? t("accounts.blockedUnblocking")
                                    : t("accounts.blockedUnblock")}
                                </button>
                                <button
                                  class="small"
                                  type="button"
                                  disabled={unblockingEmail !== null}
                                  onclick={() => (confirmUnblockEmail = null)}
                                >
                                  {t("common.cancel")}
                                </button>
                              </div>
                            </div>
                          {:else}
                            <button
                              class="small"
                              type="button"
                              disabled={unblockingEmail !== null}
                              aria-label={t("accounts.blockedUnblockAria", { email: item.email })}
                              onclick={() => {
                                blockedNotice = null;
                                confirmUnblockEmail = item.email;
                              }}
                            >
                              {t("accounts.blockedUnblock")}
                            </button>
                          {/if}
                        </li>
                      {/each}
                    </ul>
                  {/if}
                  {#if blockedNotice}
                    <p
                      class="smtp-feedback"
                      class:ok={blockedNotice.kind === "ok"}
                      role={blockedNotice.kind === "error" ? "alert" : "status"}
                    >
                      {blockedNotice.text}
                    </p>
                  {/if}
                </section>

              {#if account.mailboxes.length === 0}
                <p class="muted small-note">{t("accounts.noMailboxes")}</p>
              {:else}
                <ul class="mailboxes">
                  {#each account.mailboxes as mailbox (mailbox.id)}
                    <li>
                      <span class="mailbox-name" title={mailbox.name}>{folderLabel(mailbox)}</span>
                      {#if mailbox.role !== "custom"}
                        <span class="role">{mailbox.role}</span>
                      {/if}
                    </li>
                  {/each}
                </ul>
              {/if}
            </article>
          {/each}
        {/if}
      </section>

      <section class="add" aria-label={t("accounts.addAria")}>
        <h3>{t("accounts.addTitle")}</h3>
        <form onsubmit={onVerify}>
          <label>
            {t("accounts.displayName")}
            <input type="text" bind:value={form.displayName} autocomplete="off" placeholder={t("accounts.displayNamePlaceholder")} />
          </label>
          <label>
            {t("accounts.email")}
            <input
              type="email"
              bind:value={form.email}
              autocomplete="off"
              placeholder="user@example.com"
              aria-invalid={fieldErrors.email !== undefined}
            />
            {#if fieldErrors.email}<span class="field-error">{fieldErrors.email}</span>{/if}
          </label>
          <div class="row">
            <label>
              {t("accounts.host")}
              <input
                type="text"
                bind:value={form.imapHost}
                autocomplete="off"
                placeholder="imap.example.com"
                aria-invalid={fieldErrors.imapHost !== undefined}
              />
              {#if fieldErrors.imapHost}<span class="field-error">{fieldErrors.imapHost}</span>{/if}
            </label>
            <label class="port">
              {t("accounts.port")}
              <input
                type="number"
                min="1"
                max="65535"
                bind:value={form.imapPort}
                aria-invalid={fieldErrors.imapPort !== undefined}
              />
              {#if fieldErrors.imapPort}<span class="field-error">{fieldErrors.imapPort}</span>{/if}
            </label>
          </div>
          <fieldset class="security">
            <legend>{t("accounts.security")}</legend>
            <label class="radio">
              <input
                type="radio"
                name="security"
                checked={form.imapSecurity === "tls"}
                onchange={() => setSecurity("tls")}
              />
              {t("accounts.securityTls")}
            </label>
            <label class="radio">
              <input
                type="radio"
                name="security"
                checked={form.imapSecurity === "starttls"}
                onchange={() => setSecurity("starttls")}
              />
              {t("accounts.securityStarttls")}
            </label>
          </fieldset>
          <label>
            {t("accounts.username")}
            <input
              type="text"
              bind:value={form.username}
              autocomplete="off"
              aria-invalid={fieldErrors.username !== undefined}
            />
            {#if fieldErrors.username}<span class="field-error">{fieldErrors.username}</span>{/if}
          </label>
          <label>
            {t("accounts.password")}
            <input
              type="password"
              bind:value={form.password}
              autocomplete="new-password"
              aria-invalid={fieldErrors.password !== undefined}
            />
            {#if fieldErrors.password}<span class="field-error">{fieldErrors.password}</span>{/if}
          </label>

          <div class="form-actions">
            <button type="submit" class="primary" disabled={verifying || saving}>
              {verifying ? t("accounts.verifying") : t("accounts.verify")}
            </button>
            <button type="button" class="primary" disabled={verifying || saving} onclick={onAdd}>
              {saving ? t("accounts.adding") : t("accounts.add")}
            </button>
          </div>
        </form>

        {#if verified}
          <div class="verified" role="status">
            <h4>{t("accounts.verifiedTitle")}</h4>
            <ul class="mailboxes">
              {#each verified as mailbox (mailbox.remoteKey)}
                <li>
                  <span class="mailbox-name" title={mailbox.name}>{folderLabel(mailbox)}</span>
                  {#if mailbox.role !== "custom"}
                    <span class="role">{mailbox.role}</span>
                  {/if}
                </li>
              {/each}
            </ul>
          </div>
        {/if}
      </section>
    </div>
    </div>
  </div>
</div>

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    z-index: 30;
    display: grid;
    place-items: center;
    padding: 16px;
    background: rgba(5, 8, 12, 0.62);
  }

  .panel {
    display: flex;
    flex-direction: column;
    width: min(960px, 100%);
    max-height: 100%;
    border: 1px solid var(--border);
    border-radius: 12px;
    background: var(--bg-panel);
    box-shadow: 0 18px 48px rgba(0, 0, 0, 0.45);
    overflow: hidden;
  }

  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    flex: none;
    padding: 14px 18px;
    border-bottom: 1px solid var(--border);
  }

  .content {
    flex: 1 1 auto;
    min-height: 0;
    overflow-y: auto;
    overscroll-behavior: contain;
  }

  .head h2 {
    margin: 0;
    font-size: 15px;
  }

  .close {
    padding: 8px 14px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--bg-elevated);
    font-size: 12.5px;
  }

  .close:hover {
    background: var(--bg-hover);
  }

  .feedback {
    margin: 0;
    padding: 10px 18px;
    font-size: 13px;
    border-bottom: 1px solid var(--border);
  }

  .list-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    margin-bottom: 10px;
  }

  .list-head h3 {
    margin: 0;
    font-size: 14px;
  }

  .list-head .small {
    max-width: 100%;
    white-space: normal;
    text-align: left;
  }

  .feedback.ok {
    color: var(--text);
    background: var(--accent-soft);
  }

  .feedback.err {
    color: var(--danger);
  }

  .google-status {
    margin: 0 0 8px;
    font-size: 13px;
  }

  .google-status.ok {
    color: var(--accent, #6ea8fe);
  }

  .google-status.err {
    color: var(--danger);
  }

  .google-waiting {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    margin-bottom: 8px;
  }

  .google-waiting .google-status {
    margin-bottom: 0;
  }

  .privacy {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 14px 18px;
    border-bottom: 1px solid var(--border);
  }

  .privacy h3 {
    margin: 0;
    font-size: 14px;
  }

  .privacy-rows {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .privacy-row-item {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(220px, 300px);
    align-items: center;
    gap: 8px 20px;
    min-width: 0;
    padding: 10px 14px;
    border: 1px solid var(--border);
    border-radius: 10px;
    background: var(--bg-elevated);
  }

  .privacy-copy {
    display: flex;
    flex-direction: column;
    gap: 5px;
    min-width: 0;
  }

  .privacy-control {
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-width: 0;
  }

  .privacy-card-title {
    margin: 0;
    font-size: 13px;
    font-weight: 600;
    color: var(--text);
  }

  .privacy-switch {
    display: flex;
    flex-direction: row;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    min-width: 0;
    font-size: 13px;
    color: var(--text);
    cursor: pointer;
  }

  .privacy-switch input {
    width: 18px;
    height: 18px;
    margin: 0;
    flex: none;
    accent-color: var(--accent);
    cursor: pointer;
  }

  .privacy-switch input:disabled {
    cursor: default;
  }

  .privacy-label {
    min-width: 0;
    color: var(--text);
  }

  .privacy-hint,
  .privacy-warning,
  .privacy-cid {
    margin: 0;
    color: var(--text-muted);
    font-size: 13px;
    line-height: 1.45;
  }

  .privacy-warning {
    color: var(--text);
    padding: 8px 10px;
    border-left: 2px solid var(--accent);
    border-radius: 6px;
    background: var(--accent-soft);
  }

  .privacy-cid {
    font-size: 12.5px;
  }

  .privacy-test {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding-top: 8px;
    border-top: 1px solid var(--border);
  }

  .privacy-test-label {
    font-size: 12.5px;
    color: var(--text-muted);
  }

  .privacy-test-button {
    width: 100%;
    padding: 8px 10px;
    font-size: 12.5px;
  }

  .privacy-fieldset {
    margin: 0;
    padding: 0;
    border: 0;
    min-width: 0;
  }

  .privacy-legend {
    position: absolute;
    width: 1px;
    height: 1px;
    padding: 0;
    margin: -1px;
    overflow: hidden;
    clip: rect(0, 0, 0, 0);
    white-space: nowrap;
    border: 0;
  }

  .privacy-options {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .privacy-option {
    display: flex;
    flex-direction: row;
    align-items: center;
    gap: 8px;
    width: 100%;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: 8px;
    background: var(--bg-panel);
    font-size: 13px;
    color: var(--text);
    cursor: pointer;
  }

  .privacy-option:hover {
    background: var(--bg-hover);
  }

  .privacy-option:has(input:checked) {
    border-color: var(--accent);
    background: var(--accent-soft);
  }

  .privacy-option input {
    margin: 0;
    flex: none;
    accent-color: var(--accent);
  }

  .privacy-switch input:focus-visible,
  .privacy-option input:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }

  .privacy-fieldset:disabled .privacy-option {
    cursor: default;
    opacity: 0.65;
  }

  .privacy-fieldset:disabled .privacy-option:hover {
    background: var(--bg-panel);
  }

  .privacy-foot {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }

  .privacy-foot:empty {
    display: none;
  }

  .privacy-status {
    margin: 0;
    font-size: 12.5px;
    color: var(--text-muted);
  }

  .privacy-status.err {
    color: var(--danger);
  }

  .body {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
    align-items: start;
    gap: 0;
    min-width: 0;
    min-height: 0;
  }

  .list,
  .add {
    min-width: 0;
    min-height: 0;
    max-height: min(62vh, 720px);
    overflow-y: auto;
    overscroll-behavior: contain;
  }

  .list {
    padding: 14px 18px;
    border-right: 1px solid var(--border);
  }

  .add {
    padding: 14px 18px;
  }

  .add h3 {
    margin: 0 0 12px;
    font-size: 14px;
  }

  .muted {
    color: var(--text-dim);
    font-size: 13px;
  }

  .link {
    margin-left: 6px;
    color: var(--accent);
    text-decoration: underline;
    padding: 4px;
  }

  .account {
    min-width: 0;
    padding: 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--bg);
  }

  .account + .account {
    margin-top: 10px;
  }

  .account-head {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: 10px;
    flex-wrap: wrap;
  }

  .account-id {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }

  .account-name {
    font-weight: 600;
    font-size: 13.5px;
    overflow-wrap: anywhere;
  }

  .account-email {
    color: var(--text-dim);
    font-size: 12px;
    overflow-wrap: anywhere;
  }

  .account-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    min-width: 0;
    max-width: 100%;
  }

  .account-actions .small {
    max-width: 100%;
    white-space: normal;
    text-align: left;
    overflow-wrap: anywhere;
  }

  .small {
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--bg-elevated);
    font-size: 12px;
  }

  .small:hover:not(:disabled) {
    background: var(--bg-hover);
  }

  .small:disabled {
    color: var(--text-dim);
    cursor: default;
  }

  .small.danger {
    color: var(--danger);
  }

  .smtp-status {
    margin: 8px 0 0;
    font-size: 12px;
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }

  .smtp-status.missing {
    color: var(--text-muted);
  }

  .smtp-form {
    margin-top: 10px;
    padding: 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--bg-elevated);
  }

  .smtp-grid {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 110px;
    gap: 10px;
  }

  .smtp-security {
    display: flex;
    flex-wrap: wrap;
    gap: 14px;
    margin: 0;
    padding: 0;
    border: 0;
  }

  .smtp-security legend {
    padding: 0;
    margin-bottom: 4px;
    font-size: 12.5px;
    color: var(--text-muted);
  }

  .radio {
    flex-direction: row;
    align-items: center;
    gap: 6px;
    min-height: 32px;
    color: var(--text);
    cursor: pointer;
  }

  .field-error {
    color: var(--danger);
    font-size: 12px;
  }

  .smtp-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }

  .small.primary {
    background: var(--accent);
    border-color: var(--accent);
    color: #0b0e14;
    font-weight: 600;
  }

  .small.primary:hover:not(:disabled) {
    filter: brightness(1.06);
    background: var(--accent);
  }

  .small.primary:disabled {
    background: var(--bg-elevated);
    border-color: var(--border);
    color: var(--text-dim);
  }

  .smtp-feedback {
    margin: 0;
    font-size: 12.5px;
    overflow-wrap: anywhere;
  }

  .smtp-feedback.ok {
    color: var(--text);
  }

  .smtp-feedback[role="alert"] {
    color: var(--danger);
  }

  .confirm {
    display: flex;
    flex-direction: column;
    gap: 10px;
    margin-top: 10px;
    padding: 10px;
    border: 1px solid var(--danger);
    border-radius: var(--radius);
    font-size: 12.5px;
  }

  .confirm-actions {
    display: flex;
    gap: 8px;
  }

  .blocked {
    margin-top: 10px;
    padding: 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--bg-elevated);
  }

  .blocked-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }

  .blocked-head h4 {
    margin: 0;
    font-size: 13px;
  }

  .blocked-hint {
    margin: 6px 0 0;
    font-size: 12px;
    color: var(--text-muted);
    overflow-wrap: anywhere;
  }

  .blocked-note {
    margin: 10px 0 0;
    font-size: 12.5px;
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }

  .blocked-note.error {
    color: var(--danger);
  }

  .blocked-list {
    display: flex;
    flex-direction: column;
    gap: 8px;
    margin: 10px 0 0;
    padding: 0;
    list-style: none;
  }

  .blocked-item {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: 8px;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--bg);
    font-size: 12.5px;
  }

  .blocked-info {
    display: flex;
    flex-direction: column;
    min-width: 0;
    gap: 2px;
  }

  .blocked-email {
    font-weight: 600;
    overflow-wrap: anywhere;
  }

  .blocked-date {
    color: var(--text-dim);
    font-size: 11.5px;
    font-variant-numeric: tabular-nums;
  }

  .blocked-confirm {
    margin-top: 0;
    flex: 1 1 100%;
  }

  .mailboxes {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin: 10px 0 0;
    padding: 0;
    list-style: none;
  }

  .mailboxes li {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 4px 10px;
    border-radius: 999px;
    border: 1px solid var(--border);
    background: var(--bg-elevated);
    font-size: 12px;
    max-width: 100%;
  }

  .mailbox-name {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .role {
    color: var(--accent);
    font-size: 10.5px;
    text-transform: uppercase;
    letter-spacing: 0.05em;
  }

  .small-note {
    margin: 8px 0 0;
    font-size: 12px;
  }

  form {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  label {
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: 12.5px;
    color: var(--text-muted);
  }

  input[type="text"],
  input[type="email"],
  input[type="password"],
  input[type="number"] {
    padding: 9px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--bg);
    color: var(--text);
    font: inherit;
    min-height: 40px;
  }

  input[aria-invalid="true"] {
    border-color: var(--danger);
  }

  .row {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 110px;
    gap: 10px;
  }

  .security {
    display: flex;
    gap: 16px;
    margin: 0;
    padding: 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
  }

  .security legend {
    padding: 0 6px;
    font-size: 12px;
    color: var(--text-muted);
  }

  .radio {
    flex-direction: row;
    align-items: center;
    gap: 6px;
    color: var(--text);
    font-size: 12.5px;
  }

  .field-error {
    color: var(--danger);
    font-size: 11.5px;
  }

  .form-actions {
    display: flex;
    gap: 10px;
    flex-wrap: wrap;
    margin-top: 4px;
  }

  .primary {
    padding: 10px 14px;
    border: 1px solid var(--accent);
    border-radius: var(--radius);
    background: var(--accent-soft);
    color: var(--text);
    font-size: 13px;
  }

  .primary:hover:not(:disabled) {
    background: var(--accent);
    color: #0b0e14;
  }

  .primary:disabled {
    border-color: var(--border);
    background: var(--bg-elevated);
    color: var(--text-dim);
    cursor: default;
  }

  .verified {
    margin-top: 14px;
    padding-top: 12px;
    border-top: 1px solid var(--border);
  }

  .verified h4 {
    margin: 0 0 8px;
    font-size: 12.5px;
    color: var(--text-muted);
  }

  @media (max-width: 680px) {
    .privacy-row-item {
      grid-template-columns: minmax(0, 1fr);
      align-items: start;
      gap: 10px;
    }
  }

  @media (max-width: 720px) {
    .body {
      grid-template-columns: minmax(0, 1fr);
    }

    .list,
    .add {
      max-height: none;
      overflow-y: visible;
    }

    .list {
      border-right: none;
      border-bottom: 1px solid var(--border);
    }

    .backdrop {
      padding: 8px;
    }
  }

  @media (prefers-reduced-motion: no-preference) {
    .panel {
      animation: rise 160ms ease-out;
    }

    @keyframes rise {
      from {
        opacity: 0;
        transform: translateY(8px);
      }
      to {
        opacity: 1;
        transform: none;
      }
    }
  }
</style>
