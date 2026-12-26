/**
 * The models of a run, described to pi. `veriport launch` works out how each one runs (crates/veriport-core/src/tuning.rs)
 * and passes the result; this file only puts it in pi's terms. What is missing gets a cautious value.
 */

export interface ModelInfo {
	id: string;
	/** Whether to tell pi that the model can think. */
	reasoning?: boolean;
	/** The levels the model source accepts by name, e.g. ["low", "high", "max"]; "none" if thinking can be switched off by name. */
	levels?: string[];
	/** The level to run at, or "off". */
	thinking?: string;
	/** Context window and output limit in tokens. */
	context?: number;
	output?: number;
}

const LEVELS = ["minimal", "low", "medium", "high", "xhigh", "max"];

/** Reads the JSON array that `veriport launch` passes in. A plain string is a model nothing is known about. */
export function parseModels(text: string | undefined): ModelInfo[] {
	try {
		const parsed = JSON.parse(text || "[]");
		if (!Array.isArray(parsed)) return [];
		return parsed
			.map((item) => (typeof item === "string" ? { id: item } : item))
			.filter((item) => item && typeof item === "object" && typeof item.id === "string" && item.id.trim());
	} catch {
		return [];
	}
}

/** One entry of pi's `registerProvider({ models })`. */
export function modelEntry(info: ModelInfo) {
	const levels = info.levels ?? [];
	const named = LEVELS.some((level) => levels.includes(level));
	return {
		type: "chat",
		id: info.id,
		name: info.id,
		reasoning: info.reasoning === true,
		...(info.reasoning === true && named
			? {
					// A listed level is sent under its own name; the others are marked unsupported.
					thinkingLevelMap: {
						...Object.fromEntries(LEVELS.map((level) => [level, levels.includes(level) ? level : null])),
						...(levels.includes("none") ? {} : { off: null }),
					},
					// Named levels are efforts, not token budgets.
					compat: { forceAdaptiveThinking: true },
				}
			: {}),
		input: ["text"],
		cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
		contextWindow: info.context || 200_000,
		maxTokens: info.output || 16_384,
	};
}
