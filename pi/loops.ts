/**
 * Notices an agent that goes round in circles: the same one, two or three tool calls again and again, whatever they
 * return. Comparing only consecutive calls, or requiring equal results, misses two commands that take turns and
 * output that contains a process id.
 *
 * First the repeated calls are refused with a note saying what to do instead. An agent that keeps sending them is stopped.
 */

export type Verdict = { kind: "ok" } | { kind: "warn"; reason: string } | { kind: "stop"; reason: string };

/** The last `calls` calls consist of at most `distinct` different ones. */
const PATTERNS = [
	{ calls: 8, distinct: 2 },
	{ calls: 12, distinct: 3 },
];
/** Refused calls sent again before the agent is stopped. */
const IGNORED = 6;
/** Separate loops without a new file change in between before the agent is stopped. */
const LOOPS = 4;

/** Starts the line on stderr by which a role agent's process tells the supervisor's why it ended. */
export const STOPPED = "veriport: stopped for repeating itself";

export class LoopCheck {
	private recent: string[] = [];
	private refused = new Set<string>();
	private ignored = 0;
	private loops = 0;

	/** Call once for every tool call, before it runs. */
	next(tool: string, input: unknown): Verdict {
		const call = `${tool} ${JSON.stringify(input ?? {})}`;
		if (this.refused.has(call)) {
			this.ignored += 1;
			return this.ignored >= IGNORED ? this.stop() : this.warn(this.refused.size);
		}
		// Anything different ends the loop; the refused calls may then be made again, e.g. a test after an edit.
		this.refused.clear();
		this.ignored = 0;
		if ((tool === "edit" || tool === "write") && !this.recent.includes(call)) this.loops = 0;
		this.recent.push(call);
		if (this.recent.length > 12) this.recent.shift();
		for (const { calls, distinct } of PATTERNS) {
			if (this.recent.length < calls) continue;
			const different = new Set(this.recent.slice(-calls));
			if (different.size > distinct) continue;
			this.loops += 1;
			this.recent = [];
			this.refused = different;
			return this.loops >= LOOPS ? this.stop() : this.warn(different.size);
		}
		return { kind: "ok" };
	}

	private warn(different: number): Verdict {
		const what = different === 1 ? "the same call" : `the same ${different} calls`;
		return {
			kind: "warn",
			reason:
				`veriport: you are repeating ${what} over and over, so this one was not run. You already have its results above, and running it again will not add to them. ` +
				"Say in one sentence what you know now, then take the next step of the task: write or edit a file, or run something different. " +
				"If you are waiting for something, wait inside one command with a timeout.",
		};
	}

	private stop(): Verdict {
		return { kind: "stop", reason: `${STOPPED}: the same few tool calls were sent again after being refused, with no progress in between.` };
	}
}
