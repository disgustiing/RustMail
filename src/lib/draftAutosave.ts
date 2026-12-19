/**
 * Планировщик автосохранения черновика: debounce по изменениям, один
 * запрос сохранения одновременно, дослать последние изменения после него,
 * потерять нельзя ни одно изменение. Не зависит от Svelte и IPC.
 */

export type AutosaveStatus = "idle" | "dirty" | "saving" | "saved" | "error";

export interface AutosaveResult {
  ok: boolean;
  error: string | null;
}

export interface AutosaveOptions<T> {
  /** Задержка debounce в миллисекундах. */
  delayMs: number;
  /** Выполняет одно сохранение. Ошибка не должна глотаться. */
  save: (value: T) => Promise<void>;
  onStatus?: (status: AutosaveStatus, error: string | null) => void;
  /** Таймеры подменяются в тестах. */
  setTimer?: (fn: () => void, ms: number) => unknown;
  clearTimer?: (handle: unknown) => void;
}

interface Pending<T> {
  value: T;
}

function errorMessage(error: unknown): string {
  if (typeof error === "string") return error;
  if (error instanceof Error) return error.message;
  if (typeof error === "object" && error !== null && "message" in error) {
    const message = (error as { message?: unknown }).message;
    if (typeof message === "string" && message !== "") return message;
  }
  return "неизвестная ошибка";
}

export class DraftAutosave<T> {
  private readonly options: AutosaveOptions<T>;
  private timer: unknown = null;
  private pending: Pending<T> | null = null;
  private failed: Pending<T> | null = null;
  private inFlight: Promise<void> | null = null;
  private status: AutosaveStatus = "idle";
  private lastError: string | null = null;
  private enabled = true;
  /** Счётчик успешных сохранений: тесты и UI видят, что сохранение дошло. */
  public savedCount = 0;

  constructor(options: AutosaveOptions<T>) {
    this.options = options;
  }

  get currentStatus(): AutosaveStatus {
    return this.status;
  }

  get currentError(): string | null {
    return this.lastError;
  }

  /** Есть ли несохранённые изменения (в очереди или упавшие). */
  get hasUnsaved(): boolean {
    return this.pending !== null || this.failed !== null || this.inFlight !== null;
  }

  /** Регистрирует новое состояние; сохранение произойдёт после debounce. */
  schedule(value: T): void {
    if (!this.enabled) return;
    this.pending = { value };
    this.failed = null;
    this.setStatus("dirty", null);
    this.clearTimer();
    const setTimer =
      this.options.setTimer ?? ((fn, ms) => setTimeout(fn, ms));
    this.timer = setTimer(() => {
      this.timer = null;
      void this.kick();
    }, this.options.delayMs);
  }

  /** Принудительно сохраняет всё сейчас; ждёт и текущее, и последующие сохранения. */
  async flush(): Promise<AutosaveResult> {
    this.clearTimer();
    if (!this.enabled) return { ok: true, error: null };
    if (this.failed && !this.pending) {
      // Повторная попытка после ошибки при явном закрытии.
      this.pending = this.failed;
      this.failed = null;
    }
    while (this.inFlight || this.pending) {
      if (this.inFlight) {
        await this.inFlight;
      } else {
        await this.kick();
      }
      // Ошибка уже обработана циклом; повторно в том же flush не зацикливаемся.
      if (this.status === "error" && !this.inFlight) break;
    }
    return { ok: this.status !== "error", error: this.lastError };
  }

  /** Останавливает автосохранение (например, после успешной отправки). */
  cancel(): void {
    this.enabled = false;
    this.clearTimer();
    this.pending = null;
    this.failed = null;
  }

  private clearTimer(): void {
    if (this.timer === null) return;
    const clear =
      this.options.clearTimer ??
      ((handle: unknown) => clearTimeout(handle as ReturnType<typeof setTimeout>));
    clear(this.timer);
    this.timer = null;
  }

  private setStatus(status: AutosaveStatus, error: string | null): void {
    this.status = status;
    this.lastError = error;
    this.options.onStatus?.(status, error);
  }

  /** Запускает один цикл сохранений; параллельных циклов не бывает. */
  private kick(): Promise<void> {
    if (this.inFlight) return this.inFlight;
    const run = this.loop();
    this.inFlight = run;
    void run.finally(() => {
      if (this.inFlight === run) this.inFlight = null;
    });
    return run;
  }

  private async loop(): Promise<void> {
    while (this.pending) {
      const current = this.pending;
      this.pending = null;
      this.setStatus("saving", null);
      try {
        await this.options.save(current.value);
        this.savedCount += 1;
        if (!this.pending) this.setStatus("saved", null);
      } catch (error) {
        this.failed = current;
        this.setStatus("error", errorMessage(error));
        return;
      }
    }
  }
}
