export interface SelectableMessage {
  id: number;
}

/** Выбор после загрузки списка: сохраняется только явно выбранное письмо,
 *  если оно всё ещё есть в списке; иначе письмо не выбрано. */
export function selectionAfterListLoad(
  keepId: number | null,
  messages: readonly SelectableMessage[],
): number | null {
  if (keepId === null) return null;
  return messages.some((message) => message.id === keepId) ? keepId : null;
}
