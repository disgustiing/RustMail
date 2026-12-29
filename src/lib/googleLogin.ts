import type { GoogleLoginFinished, GoogleLoginStarted } from "./types";

/** Состояние одной попытки входа Google в экране аккаунтов. */
export type GoogleLoginState =
  | { status: "idle" }
  | { status: "starting" }
  | { status: "waiting"; attemptId: number }
  | { status: "connected"; email: string }
  | { status: "cancelled" }
  | { status: "error"; message: string };

export function initialGoogleLoginState(): GoogleLoginState {
  return { status: "idle" };
}

/** Запуск разрешён, только когда нет другой попытки и не идёт сохранение Client ID. */
export function canStartGoogleLogin(state: GoogleLoginState, configBusy: boolean): boolean {
  return !configBusy && state.status !== "starting" && state.status !== "waiting";
}

/** Синхронно занимает слот попытки до ответа IPC, чтобы двойной клик не запустил две. */
export function beginGoogleLoginStart(): GoogleLoginState {
  return { status: "starting" };
}

function cleanText(value: string | null | undefined): string | null {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : null;
}

/**
 * Проверяет безопасное событие из Rust. Полезная нагрузка — только номер
 * попытки, статус, id/email аккаунта, код и сообщение; токенов здесь нет.
 */
export function parseGoogleLoginFinished(raw: unknown): GoogleLoginFinished | null {
  if (typeof raw !== "object" || raw === null) return null;
  const value = raw as Record<string, unknown>;
  if (
    typeof value.attemptId !== "number" ||
    !Number.isInteger(value.attemptId) ||
    value.attemptId <= 0
  ) {
    return null;
  }
  if (
    value.status !== "connected" &&
    value.status !== "cancelled" &&
    value.status !== "error"
  ) {
    return null;
  }
  const text = (field: unknown): string | null =>
    typeof field === "string" ? field : null;
  return {
    attemptId: value.attemptId,
    status: value.status,
    accountId: text(value.accountId),
    email: text(value.email),
    code: text(value.code),
    message: text(value.message),
  };
}

/** Применяет событие только к текущей ожидающей попытке с тем же номером. */
export function applyGoogleLoginEvent(
  state: GoogleLoginState,
  event: GoogleLoginFinished,
  fallbackError: string,
): GoogleLoginState {
  if (state.status !== "waiting" || state.attemptId !== event.attemptId) {
    return state;
  }
  if (event.status === "connected") {
    return { status: "connected", email: event.email ?? "" };
  }
  if (event.status === "cancelled") {
    return { status: "cancelled" };
  }
  return { status: "error", message: cleanText(event.message) ?? fallbackError };
}

/** Применяет ответ start_google_login; чужой или недопустимый номер не оставляет «starting». */
export function applyGoogleLoginStarted(
  state: GoogleLoginState,
  started: GoogleLoginStarted,
  fallbackError: string,
): GoogleLoginState {
  if (state.status !== "starting") return state;
  if (!Number.isInteger(started.attemptId) || started.attemptId <= 0) {
    return { status: "error", message: fallbackError };
  }
  return { status: "waiting", attemptId: started.attemptId };
}

export function applyGoogleLoginStartError(
  state: GoogleLoginState,
  message: string | null | undefined,
  fallbackError: string,
): GoogleLoginState {
  if (state.status !== "starting") return state;
  return { status: "error", message: cleanText(message) ?? fallbackError };
}

/** Отмена не подтверждена (попытка уже завершилась) — возвращаем idle только свою попытку. */
export function applyGoogleLoginCancelResult(
  state: GoogleLoginState,
  attemptId: number,
  cancelled: boolean,
): GoogleLoginState {
  if (cancelled) return state;
  if (state.status === "waiting" && state.attemptId === attemptId) {
    return initialGoogleLoginState();
  }
  return state;
}

/** Ошибка IPC отмены не должна перетирать уже пришедшее событие этой попытки. */
export function applyGoogleLoginCancelError(
  state: GoogleLoginState,
  attemptId: number,
  message: string | null | undefined,
  fallbackError: string,
): GoogleLoginState {
  if (state.status !== "waiting" || state.attemptId !== attemptId) return state;
  return { status: "error", message: cleanText(message) ?? fallbackError };
}
