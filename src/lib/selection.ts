export type BulkTarget = "folder" | "ids";

/** Число выбранных писем: в режиме всей папки — реальное число писем папки. */
export function selectionCount(
  selectAllFolder: boolean,
  folderTotal: number,
  selectedIds: ReadonlySet<number>,
): number {
  return selectAllFolder ? folderTotal : selectedIds.size;
}

/** Для массовых операций: вся папка на сервере или явный список id. */
export function bulkTarget(selectAllFolder: boolean, kind: string): BulkTarget {
  return selectAllFolder && kind !== "allSeen" ? "folder" : "ids";
}

/** Показывать ли кнопку «Выбрать все N писем в папке». */
export function canSelectAllInFolder(
  selectAllFolder: boolean,
  folderTotal: number,
  selectedLoaded: number,
): boolean {
  return !selectAllFolder && folderTotal > selectedLoaded && folderTotal > 0;
}
