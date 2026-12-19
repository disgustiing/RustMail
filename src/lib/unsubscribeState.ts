/**
 * Жизненный цикл состояния диалога отписки.
 *
 * Диалог временный: результат прошлой попытки, признак уже отправленного
 * One-Click POST и флаг загрузки очищаются при закрытии меню, при новом
 * открытии и при смене письма. Счётчик seq отбрасывает устаревшие ответы
 * запросов, завершившихся после сброса или смены письма.
 */
export type UnsubscribeOutcomeKind = "ok" | "error" | "uncertain";

export interface UnsubscribeOutcome {
  kind: UnsubscribeOutcomeKind;
  text: string;
}

export interface UnsubscribeUiState {
  open: boolean;
  busy: boolean;
  /** One-Click POST уже отправлялся в рамках текущего открытого меню. */
  attempted: boolean;
  outcome: UnsubscribeOutcome | null;
  seq: number;
}

export function initialUnsubscribeState(): UnsubscribeUiState {
  return { open: false, busy: false, attempted: false, outcome: null, seq: 0 };
}

/** Полный сброс: смена письма или уничтожение компонента. */
export function resetUnsubscribeState(state: UnsubscribeUiState): UnsubscribeUiState {
  return {
    open: false,
    busy: false,
    attempted: false,
    outcome: null,
    seq: state.seq + 1,
  };
}

/** Открытие меню по явному нажатию «Отписаться»: старый результат не показывается. */
export function openUnsubscribeMenu(state: UnsubscribeUiState): UnsubscribeUiState {
  return {
    open: true,
    busy: false,
    attempted: false,
    outcome: null,
    seq: state.seq + 1,
  };
}

/**
 * Закрытие меню. Во время выполнения запроса меню не закрывается;
 * после закрытия временный результат и признак попытки очищаются.
 */
export function closeUnsubscribeMenu(state: UnsubscribeUiState): UnsubscribeUiState | null {
  if (state.busy) return null;
  return resetUnsubscribeState(state);
}

export interface UnsubscribeOperationStart {
  state: UnsubscribeUiState;
  seq: number;
}

/**
 * Начало One-Click POST: запрещено при уже идущем запросе или повторной
 * попытке в том же открытом меню. Старый результат сбрасывается.
 */
export function beginOneClick(state: UnsubscribeUiState): UnsubscribeOperationStart | null {
  if (state.busy || state.attempted) return null;
  const seq = state.seq + 1;
  return {
    seq,
    state: { ...state, busy: true, attempted: true, outcome: null, seq },
  };
}

/** Начало операции открытия сайта или mailto: запрещено при идущем запросе. */
export function beginUnsubscribeOperation(
  state: UnsubscribeUiState,
): UnsubscribeOperationStart | null {
  if (state.busy) return null;
  const seq = state.seq + 1;
  return {
    seq,
    state: { ...state, busy: true, outcome: null, seq },
  };
}

/**
 * Завершение запроса: результат применяется, только если с момента старта
 * состояние не сбрасывалось и не открывалось заново (seq совпадает).
 */
export function finishUnsubscribeOperation(
  state: UnsubscribeUiState,
  seq: number,
  outcome: UnsubscribeOutcome,
): UnsubscribeUiState {
  if (state.seq !== seq) return state;
  return { ...state, busy: false, outcome };
}
