import { expect, test } from "vitest";

import { formatGigabytes, modelView } from "./languageModel";
import type { LanguageModelDownload, LanguageModelStatus } from "./types";

const GIB = 2 ** 30;

const status = (download: LanguageModelDownload, memoryBytes = 32 * GIB): LanguageModelStatus => ({
  id: "gemma-4-12b-it",
  name: "Gemma 4 12B",
  quantisation: "Q4_K_M",
  source: "bartowski/gemma-4-12B-it-GGUF on Hugging Face",
  licence: { name: "Apache License 2.0", url: "https://www.apache.org/licenses/LICENSE-2.0" },
  revision: "2ae7d41",
  totalBytes: 7_662_533_088,
  usableRevision: download.state === "ready" ? "2ae7d41" : null,
  memoryBytes,
  minMemoryBytes: 16 * GIB,
  supported: memoryBytes >= 16 * GIB,
  ...download,
});

test("sizes are decimal gigabytes with one decimal", () => {
  expect(formatGigabytes(7_662_533_088)).toBe("7.7 GB");
  expect(formatGigabytes(0)).toBe("0.0 GB");
});

test("each download state has one line and its buttons", () => {
  expect(modelView(status({ state: "missing" }))).toEqual({
    line: "Not on this Mac. Bircher needs it to write enhanced notes.",
    progress: null,
    actions: [{ action: "download", label: "Download 7.7 GB" }],
    failed: false,
  });
  expect(modelView(status({ state: "downloading", doneBytes: 1_915_633_272 }))).toEqual({
    line: "Downloading: 1.9 GB of 7.7 GB (25%)",
    progress: 0.25,
    actions: [{ action: "stop", label: "Stop" }],
    failed: false,
  });
  expect(modelView(status({ state: "partial", doneBytes: 1_200_000_000 }))).toEqual({
    line: "The download stopped at 1.2 GB of 7.7 GB.",
    progress: null,
    actions: [
      { action: "download", label: "Continue download" },
      { action: "delete", label: "Delete" },
    ],
    failed: false,
  });
  expect(modelView(status({ state: "verifying" })).line).toBe("Checking the file.");
  expect(modelView(status({ state: "ready" })).actions).toEqual([{ action: "delete", label: "Delete model" }]);
  expect(modelView(status({ state: "failed", doneBytes: 0, reason: "invalid input: no network" }))).toEqual({
    line: "invalid input: no network",
    progress: null,
    actions: [{ action: "download", label: "Try again" }],
    failed: true,
  });
});

test("a Mac with too little memory gets the reason and no download button", () => {
  expect(modelView(status({ state: "missing" }, 8 * GIB))).toEqual({
    line: "Gemma 4 12B needs a Mac with 16 GB of memory. This Mac has 8 GB.",
    progress: null,
    actions: [],
    failed: false,
  });
});
