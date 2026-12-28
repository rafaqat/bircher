import type { ProgramCommand } from "./types";

/** A word of a shell command. A word with a character that the shell reads gets single quotes. */
function shellWord(word: string): string {
  return /^[A-Za-z0-9_\/.:=@%+-]+$/.test(word) ? word : `'${word.replace(/'/g, "'\\''")}'`;
}

/** The command of the bridge as one line for a terminal or for the settings of an MCP client. */
export function programCommandLine({ command, args }: ProgramCommand): string {
  return [command, ...args].map(shellWord).join(" ");
}
