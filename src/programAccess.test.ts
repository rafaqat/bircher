import { expect, test } from "vitest";

import { programCommandLine } from "./programAccess";

test("the command of the bridge is one line, and a path with a space or a quote gets quotes", () => {
  expect(programCommandLine({ command: "/Applications/Bircher.app/Contents/MacOS/bircher", args: ["--mcp"] })).toBe(
    "/Applications/Bircher.app/Contents/MacOS/bircher --mcp",
  );
  expect(programCommandLine({ command: "/Users/a b/Bircher.app/Contents/MacOS/bircher", args: ["--mcp"] })).toBe(
    "'/Users/a b/Bircher.app/Contents/MacOS/bircher' --mcp",
  );
  expect(programCommandLine({ command: "/Users/o'neil/bircher", args: ["--mcp"] })).toBe(
    "'/Users/o'\\''neil/bircher' --mcp",
  );
});
