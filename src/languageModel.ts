import type { LanguageModelStatus } from "./types";

/** Decimal gigabytes with one decimal, as Finder shows a file size. */
export function formatGigabytes(bytes: number): string {
  return `${(bytes / 1e9).toFixed(1)} GB`;
}

export type ModelAction = "download" | "stop" | "delete";

export interface ModelView {
  /** One sentence that says where the model is. */
  line: string;
  /** 0 to 1 while bytes arrive, else null. */
  progress: number | null;
  /** The buttons, the main one first. */
  actions: { action: ModelAction; label: string }[];
  /** True when `line` reports a fault. */
  failed: boolean;
}

/** `need` ends the sentence "Bircher needs it …" for a model that is not on this Mac. */
export function modelView(status: LanguageModelStatus, need = "to write enhanced notes"): ModelView {
  const total = formatGigabytes(status.totalBytes);
  const view = (line: string, actions: ModelView["actions"] = [], more: Partial<ModelView> = {}): ModelView => ({
    line,
    actions,
    progress: null,
    failed: false,
    ...more,
  });
  const remove = { action: "delete" as const, label: "Delete" };
  if (status.state === "ready") return view("Ready on this Mac.", [{ action: "delete", label: "Delete model" }]);
  if (!status.supported) {
    return view(
      `${status.name} needs a Mac with ${Math.round(status.minMemoryBytes / 2 ** 30)} GB of memory. ` +
        `This Mac has ${Math.round(status.memoryBytes / 2 ** 30)} GB.`,
      status.state === "partial" ? [remove] : [],
    );
  }
  switch (status.state) {
    case "missing":
      return view(`Not on this Mac. Bircher needs it ${need}.`, [
        { action: "download", label: `Download ${total}` },
      ]);
    case "partial":
      return view(`The download stopped at ${formatGigabytes(status.doneBytes)} of ${total}.`, [
        { action: "download", label: "Continue download" },
        remove,
      ]);
    case "downloading": {
      const progress = status.totalBytes > 0 ? status.doneBytes / status.totalBytes : 0;
      return view(
        `Downloading: ${formatGigabytes(status.doneBytes)} of ${total} (${Math.floor(progress * 100)}%)`,
        [{ action: "stop", label: "Stop" }],
        { progress },
      );
    }
    case "verifying":
      return view("Checking the file.", [{ action: "stop", label: "Stop" }]);
    case "failed":
      return view(
        status.reason,
        [{ action: "download", label: "Try again" }, ...(status.doneBytes > 0 ? [remove] : [])],
        { failed: true },
      );
  }
}
