/** How the extension starts another pi like the one it runs in. */

import * as fs from "node:fs";
import * as path from "node:path";

/**
 * A standalone pi (compiled with Bun) reports its embedded entry as argv[1]: "/$bunfs/root/..." on macOS and Linux,
 * "B:/~BUN/root/..." on Windows. The file seems to exist from inside pi, but passed on it would arrive as a message.
 */
export function isEmbedded(script: string): boolean {
	return script.startsWith("/$bunfs/root/") || /^[A-Za-z]:[\\/]~BUN[\\/]root[\\/]/.test(script);
}

export function piInvocation(
	args: string[],
	script: string | undefined = process.argv[1],
	program: string = process.execPath,
	exists: (file: string) => boolean = fs.existsSync,
): { command: string; args: string[] } {
	if (script && !isEmbedded(script) && exists(script)) {
		return { command: program, args: [script, ...args] };
	}
	if (!/^(node|bun)(\.exe)?$/.test(path.basename(program.replaceAll("\\", "/")).toLowerCase())) {
		return { command: program, args };
	}
	return { command: "pi", args };
}
