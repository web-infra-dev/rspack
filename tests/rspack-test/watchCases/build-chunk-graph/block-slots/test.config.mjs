import { checkChunkModules } from "@rspack/test-tools";

export default {
	checkStats(step, stats, log) {
		const index = Number(step);
		const [first, second] = index < 2 ? ["a", "b"] : ["b", "a"];
		checkChunkModules(stats, {
			first: [`${first}.js`],
			second: [`${second}.js`]
		});
		if (index === 1) expect(log).not.toContain("<t> rebuild chunk graph");
		const origin = stats.chunks.find(c => c.names.includes("first")).origins[0];
		expect(origin.request).toBe(index === 4 ? "./x" : `./${first}`);
		expect(origin.loc).toMatch(index >= 3 ? /^4:/ : /^3:/);
		return true;
	}
};
