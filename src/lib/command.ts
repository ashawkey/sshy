/**
 * Tab titles for ssh terminals, like VS Code's: the name of the running
 * command. The local process is always `ssh`, so the command is read from the
 * line the user submits at a shell prompt, and cleared when a prompt returns.
 */

/** Characters that end a shell prompt (bash/sh `$`, root `#`, zsh `%`, starship `❯`). */
const PROMPT_END = /[$#%❯›»](?=\s|$)/;

/** Wrappers whose argument is the real command. */
const WRAPPERS = new Set(["sudo", "doas", "env", "nohup", "time", "exec", "nice", "command", "builtin", "stdbuf", "caffeinate"]);

/**
 * Split a submitted line into the prompt and the command's program name.
 * Returns null when there is no recognisable prompt or no command (empty line).
 */
export function parseSubmittedLine(line: string): { prompt: string; name: string } | null {
  const m = PROMPT_END.exec(line);
  if (!m) return null;
  const promptEnd = m.index + m[0].length;
  const prompt = line.slice(0, promptEnd);
  const name = commandName(line.slice(promptEnd));
  return name ? { prompt, name } : null;
}

/** Program name of a command line: skips `VAR=x`, wrappers and their flags, paths. */
export function commandName(cmd: string): string | null {
  const words = cmd.trim().split(/\s+/).filter(Boolean);
  for (let i = 0; i < words.length; i++) {
    const w = words[i];
    if (/^[A-Za-z_][A-Za-z0-9_]*=/.test(w)) continue; // FOO=bar
    if (WRAPPERS.has(w)) {
      // skip the wrapper's own options, e.g. `sudo -u root`, `nice -n 10`
      while (i + 1 < words.length && words[i + 1].startsWith("-")) {
        i++;
        if (/^-[un]$/.test(words[i]) && i + 1 < words.length) i++;
      }
      continue;
    }
    const base = w.replace(/^["']|["']$/g, "").split("/").pop() ?? "";
    return base && !/^[|&;<>()]/.test(base) ? base : null;
  }
  return null;
}

/**
 * Whether the text before the cursor is a fresh shell prompt (the command has
 * finished): either the same prompt the command was typed at, or any line
 * ending in a prompt character (the prompt changes after `cd`).
 */
export function isPromptLine(beforeCursor: string, prompt: string): boolean {
  const t = beforeCursor.replace(/\s+$/, "");
  if (!t) return false;
  if (t === prompt.replace(/\s+$/, "")) return true;
  // A prompt leaves the cursor after "<char> " (e.g. "$ "); output such as
  // "downloading 100%" doesn't.
  return /\S.*[$#%❯›»] $/.test(beforeCursor);
}

/**
 * Working directory shown in a shell prompt, for idle tab titles:
 * "user@host:~/proj$" (bash), "user@host ~/proj %" (zsh), "~/proj ❯".
 */
export function promptCwd(prompt: string): string | null {
  const t = prompt.replace(/\s+$/, "");
  const m =
    /:\s*([~/][^\s$#%]*)\s*[$#%❯›»]$/.exec(t) ?? // bash: user@host:~/dir$
    /\s([~/]\S*)\s*[$#%❯›»]$/.exec(t) ?? // zsh/others: user@host ~/dir %
    /^([~/]\S*)\s*[$#%❯›»]$/.exec(t); // ~/dir ❯
  return m ? m[1] : null;
}

/** Compact label for a directory: its last component ("~" and "/" as is). */
export function dirLabel(cwd: string): string {
  if (cwd === "~" || cwd === "/") return cwd;
  return cwd.replace(/\/+$/, "").split("/").pop() || cwd;
}
