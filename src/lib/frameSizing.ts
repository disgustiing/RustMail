/** Устойчивость авто-высоты iframe: защита от петли «высота → контент → высота». */

export const MIN_FRAME_HEIGHT = 200;
export const MAX_FRAME_HEIGHT = 20_000;
/** Сколько подряд однонаправленных изменений считаем нормой (догрузка картинок),
 * после чего измерение признаётся нестабильным. */
export const MAX_DIRECTION_STREAK = 6;

export interface HeightState {
  last: number | null;
  direction: -1 | 0 | 1;
  streak: number;
  runaway: boolean;
}

export interface HeightDecision {
  state: HeightState;
  /** Новая высота iframe или null — измерение нестабильно, нужен резервный режим. */
  height: number | null;
}

export function createHeightState(): HeightState {
  return { last: null, direction: 0, streak: 0, runaway: false };
}

/**
 * Письмо с высотой, зависящей от вьюпорта (например `min-height: 100vh`), после
 * каждого изменения iframe даёт новую высоту «плюс поля» — авто-высота уходит в
 * бесконечный цикл и вешает WebView. Серия однонаправленных шагов или выход за
 * предел переводит измерение в резервный режим с прокруткой внутри кадра.
 */
export function decideFrameHeight(state: HeightState, measured: number): HeightDecision {
  if (state.runaway) return { state, height: null };
  if (!Number.isFinite(measured) || measured > MAX_FRAME_HEIGHT) {
    return { state: { ...state, runaway: true }, height: null };
  }
  const next = Math.max(MIN_FRAME_HEIGHT, Math.ceil(measured));
  if (state.last === null) {
    return { state: { ...state, last: next, direction: 0, streak: 0 }, height: next };
  }
  if (next === state.last) {
    return { state: { ...state, direction: 0, streak: 0 }, height: next };
  }
  const direction: -1 | 1 = next > state.last ? 1 : -1;
  const streak = state.direction === direction ? state.streak + 1 : 1;
  if (streak > MAX_DIRECTION_STREAK) {
    return {
      state: { ...state, last: next, direction, streak, runaway: true },
      height: null,
    };
  }
  return { state: { ...state, last: next, direction, streak }, height: next };
}
