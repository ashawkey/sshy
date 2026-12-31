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
  if (prompt && beforeCursor.trimEnd() === prompt.trimEnd()) return true;
  // Check the suffix first: a long line of ordinary output is not a prompt.
  return /[$#%❯›»] $/.test(beforeCursor) && /\S/.test(beforeCursor.slice(0, -2));
}

/** Unlike title detection, require the entire line to be a known shell
 * prompt. Callers must also check for input to the right of the cursor. */
export function isIdlePrompt(before: string, powershell: boolean): boolean {
  if (powershell) {
    return /^(?:\([^)]+\) |\[[^\]]+\] )*PS [^<>]+> $/.test(before) && windowsPromptCwd(before) !== null;
  }
  if (!/[$#%❯›»] $/.test(before)) return false;
  const prefix = before.slice(0, -2).replace(/^(?:\([\w.-]+\) )+/, "");
  // bash (user@host:~/dir), zsh (user@host dir %), path + starship,
  // and the common [user@host dir] prompt. Never accept a bare terminator.
  return /^(?:[\w.-]+@[\w.-]+(?::[~/][^\s$#%❯›»]*| [^\s$#%❯›»]+ )?|[~/][^\s$#%❯›»]* ?|\[[\w.-]+@[\w.-]+(?: [^\s$#%❯›»]+)?\])$/.test(prefix);
}

/**
 * Working directory shown in a shell prompt, for idle tab titles:
 * "user@host:~/proj$" (bash), "user@host ~/proj %" (zsh), "~/proj ❯".
 */
export function promptCwd(prompt: string): string | null {
  const t = prompt.trimEnd();
  const m =
    /:\s*([~/][^\s$#%]*)\s*[$#%❯›»]$/.exec(t) ?? // bash: user@host:~/dir$
    /\s([~/]\S*)\s*[$#%❯›»]$/.exec(t) ?? // zsh/others: user@host ~/dir %
    /^([~/]\S*)\s*[$#%❯›»]$/.exec(t); // ~/dir ❯
  return m ? m[1] : null;
}

/**
 * Working directory shown in a Windows shell prompt (PowerShell, cmd.exe,
 * starship/custom prompts with a drive or `~\` path).
 */
export function windowsPromptCwd(beforeCursor: string): string | null {
  const m =
    /^(?:\([^)]+\)\s+|\[[^\]]+\]\s+)*PS (?:Microsoft\.PowerShell\.Core\\FileSystem::)?([A-Za-z]:\\[^<>|"?*\r\n]*|\\\\[^<>|"?*\r\n]+)>+\s*$/.exec(
      beforeCursor,
    ) ??
    /^([A-Za-z]:\\[^<>|"?*\r\n]*)>\s*$/.exec(beforeCursor) ??
    /(?:^|\s)((?:[A-Za-z]:\\|~\\)[^\s<>|"?*\r\n]*)\s*[$#%❯›»]\s*$/.exec(beforeCursor);
  if (!m) return null;
  const raw = m[1].trim();
  if (!raw) return null;
  return /^[A-Za-z]:\\+$/.test(raw) ? raw.slice(0, 3) : raw.replace(/\\+$/, "");
}

/** Working directory from an OSC 7 sequence (`file://host/path`). */
export function osc7Cwd(data: string): string | null {
  const m = /^file:\/\/[^/]*(\/.*)$/i.exec(data.trim());
  if (!m) return null;
  let path: string;
  try {
    path = decodeURIComponent(m[1]);
  } catch {
    return null;
  }
  // Windows file URI: /C:/Users/foo -> C:\Users\foo
  if (/^\/[A-Za-z]:(?:\/|$)/.test(path)) {
    const win = path.slice(1).replace(/\//g, "\\");
    return win.length === 2 ? win + "\\" : win;
  }
  return path || null;
}

/** Working directory from an OSC 9;9 sequence (`9;<path>`, Windows Terminal / pwsh). */
export function osc9Cwd(data: string): string | null {
  if (!data.startsWith("9;")) return null;
  const dir = data.slice(2).trim();
  return dir || null;
}

/** Compact label for a directory: its last component ("~", "/" and drive roots as is). */
export function dirLabel(cwd: string): string {
  if (cwd === "~" || cwd === "/" || /^[A-Za-z]:[\\/]*$/.test(cwd)) return cwd;
  return cwd.replace(/[\\/]+$/, "").split(/[\\/]/).pop() || cwd;
}
