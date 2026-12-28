export default {
	checkStats(step, stats, log) {
		// Both a prefetch change on the second import and a split into two groups invalidate reuse.
		const rebuild = step !== "1";
		expect(log.includes("<t> rebuild chunk graph")).toBe(rebuild);
		if (step !== "0") {
			expect(log.includes("module topology change detected")).toBe(rebuild);
		}

		const lazy = stats.chunks.find(chunk => chunk.names.includes("lazy"));
		expect(lazy.origins.map(origin => origin.request).sort()).toEqual(
			step === "3" ? ["./lazy-second"] : ["./lazy", "./lazy-second"]
		);
		return true;
	}
};
