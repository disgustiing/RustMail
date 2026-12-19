/**
 * Состояние диагностической кнопки «Отправить тестовое уведомление».
 * Не трогает почтовые данные: только вызов IPC и отображение результата.
 */

export type TestNotificationState =
  | { status: "idle" }
  | { status: "sending" }
  | { status: "ok" }
  | { status: "error"; error: string };

export function canSendTestNotification(state: TestNotificationState): boolean {
  return state.status !== "sending";
}

export async function runTestNotification(
  send: () => Promise<void>,
  errorText: (error: unknown) => string,
): Promise<TestNotificationState> {
  try {
    await send();
    return { status: "ok" };
  } catch (error) {
    return { status: "error", error: errorText(error) };
  }
}
