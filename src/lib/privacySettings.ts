/**
 * Правила приватности для One-Click отписки и внешних изображений.
 *
 * Настройка управляет только дополнительным подтверждением One-Click и
 * моментом загрузки внешних изображений. Сетевая политика (HTTPS-only,
 * один HTTPS-редирект на тот же хост, проверка публичных IP, CSP и sandbox)
 * не зависит от неё и остаётся в Rust.
 */
import type { AppSettings } from "./types";

export const DEFAULT_APP_SETTINGS: AppSettings = {
  one_click_confirm: true,
  auto_load_images: false,
  notify_new_mail: true,
};

/** Приводит ответ хранилища к безопасным значениям по умолчанию. */
export function normalizeAppSettings(raw: unknown): AppSettings {
  const record =
    typeof raw === "object" && raw !== null ? (raw as Record<string, unknown>) : {};
  return {
    one_click_confirm:
      typeof record.one_click_confirm === "boolean"
        ? record.one_click_confirm
        : DEFAULT_APP_SETTINGS.one_click_confirm,
    auto_load_images:
      typeof record.auto_load_images === "boolean"
        ? record.auto_load_images
        : DEFAULT_APP_SETTINGS.auto_load_images,
    notify_new_mail:
      typeof record.notify_new_mail === "boolean"
        ? record.notify_new_mail
        : DEFAULT_APP_SETTINGS.notify_new_mail,
  };
}

/** Минимальные данные плана отписки, нужные для решения о подтверждении. */
export interface OneClickPlan {
  one_click: boolean;
  https_url: string | null;
}

/** One-Click POST возможен только при валидном HTTPS-адресе отписки. */
export function canSendOneClick(plan: OneClickPlan | null | undefined): boolean {
  return Boolean(plan && plan.one_click && plan.https_url);
}

/** Требуется ли подтверждение перед One-Click POST. */
export function oneClickNeedsConfirmation(
  settings: Pick<AppSettings, "one_click_confirm">,
  plan: OneClickPlan | null | undefined,
): boolean {
  if (!canSendOneClick(plan)) return true;
  return settings.one_click_confirm;
}

/**
 * Отправлять ли POST сразу после явного нажатия кнопки «Отписаться».
 * Никогда не истинно при включённом подтверждении и без доступного One-Click.
 */
export function shouldSendOneClickOnClick(
  settings: Pick<AppSettings, "one_click_confirm">,
  plan: OneClickPlan | null | undefined,
): boolean {
  return canSendOneClick(plan) && !oneClickNeedsConfirmation(settings, plan);
}

export type UnsubscribeAction = "send-one-click" | "choose";

/**
 * Что делать сразу после нажатия кнопки «Отписаться»:
 * - `send-one-click` — подтверждение выключено, POST уходит сразу;
 * - `choose` — показать диалог выбора способа и ждать отдельного подтверждения.
 * Открытие письма и фоновые задачи эту функцию не вызывают.
 */
export function initialUnsubscribeAction(
  settings: Pick<AppSettings, "one_click_confirm">,
  plan: OneClickPlan | null | undefined,
): UnsubscribeAction {
  return shouldSendOneClickOnClick(settings, plan) ? "send-one-click" : "choose";
}

/** Нужно ли автоматически загрузить внешние изображения после открытия письма. */
export function shouldAutoLoadImages(
  settings: Pick<AppSettings, "auto_load_images">,
  hasRemoteContent: boolean,
  view: "html" | "text",
): boolean {
  return settings.auto_load_images && hasRemoteContent && view === "html";
}
