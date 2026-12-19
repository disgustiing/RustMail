/** Ширины колонок «папки | письма» с сохранением между запусками. */

export interface ColumnWidths {
  sidebar: number;
  list: number;
}

export type ColumnKind = "sidebar" | "list";

export const DEFAULT_COLUMNS: ColumnWidths = { sidebar: 232, list: 360 };
export const SIDEBAR_MIN = 160;
export const SIDEBAR_MAX = 420;
export const LIST_MIN = 240;
export const LIST_MAX = 640;
export const VIEWER_MIN = 320;
export const STORAGE_KEY = "rustmail.columns.v1";

function clamp(value: number, min: number, max: number): number {
  return Math.min(Math.max(value, min), Math.max(min, max));
}

/** Приводит ширины к допустимым границам с учётом ширины окна: просмотр письма
 * всегда сохраняет не меньше VIEWER_MIN пикселей, пока это возможно. */
export function clampColumns(widths: ColumnWidths, viewport: number): ColumnWidths {
  const total = Number.isFinite(viewport) && viewport > 0 ? viewport : 1280;
  const sidebarMaxForViewport = Math.max(
    SIDEBAR_MIN,
    total - LIST_MIN - VIEWER_MIN,
  );
  const sidebar = clamp(
    Math.round(Number.isFinite(widths.sidebar) ? widths.sidebar : DEFAULT_COLUMNS.sidebar),
    SIDEBAR_MIN,
    Math.min(SIDEBAR_MAX, sidebarMaxForViewport),
  );
  const listMaxForViewport = Math.max(
    LIST_MIN,
    Math.min(LIST_MAX, total - sidebar - VIEWER_MIN),
  );
  const list = clamp(
    Math.round(Number.isFinite(widths.list) ? widths.list : DEFAULT_COLUMNS.list),
    LIST_MIN,
    listMaxForViewport,
  );
  return { sidebar, list };
}

/** Сдвигает перетаскиваемый разделитель на delta пикселей. */
export function resizeColumns(
  kind: ColumnKind,
  current: ColumnWidths,
  delta: number,
  viewport: number,
): ColumnWidths {
  const base = clampColumns(current, viewport);
  if (kind === "sidebar") {
    return clampColumns({ ...base, sidebar: base.sidebar + delta }, viewport);
  }
  return clampColumns({ ...base, list: base.list + delta }, viewport);
}

export function isDefaultColumns(widths: ColumnWidths): boolean {
  return (
    widths.sidebar === DEFAULT_COLUMNS.sidebar && widths.list === DEFAULT_COLUMNS.list
  );
}

export function loadColumns(storage: Pick<Storage, "getItem"> | null): ColumnWidths {
  if (!storage) return { ...DEFAULT_COLUMNS };
  try {
    const raw = storage.getItem(STORAGE_KEY);
    if (!raw) return { ...DEFAULT_COLUMNS };
    const parsed: unknown = JSON.parse(raw);
    if (typeof parsed !== "object" || parsed === null) return { ...DEFAULT_COLUMNS };
    const { sidebar, list } = parsed as Partial<ColumnWidths>;
    const valid = (value: unknown): value is number =>
      typeof value === "number" && Number.isFinite(value) && value > 0;
    return clampColumns(
      {
        sidebar: valid(sidebar) ? sidebar : DEFAULT_COLUMNS.sidebar,
        list: valid(list) ? list : DEFAULT_COLUMNS.list,
      },
      1280,
    );
  } catch {
    return { ...DEFAULT_COLUMNS };
  }
}

export function saveColumns(
  storage: Pick<Storage, "setItem"> | null,
  widths: ColumnWidths,
): void {
  if (!storage) return;
  try {
    storage.setItem(STORAGE_KEY, JSON.stringify(widths));
  } catch {
    // Хранилище может быть недоступно — раскладка просто не сохранится.
  }
}
