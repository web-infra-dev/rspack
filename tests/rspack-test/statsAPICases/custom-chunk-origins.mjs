/** @type {import('@rspack/test-tools').TStatsAPICaseConfig} */
export default {
	description: "should preserve raw chunk origins for custom stats factories",
	options(context) {
		return {
			context: context.getSource(),
			entry: "./fixtures/chunk-b"
		};
	},
	check(stats) {
		const { compilation } = stats;
		compilation.hooks.statsFactory.tap("CountOrigins", factory => {
			factory.hooks.extract.for("chunk").tap("CountOrigins", (object, data) => {
				object.originCount = data.origins.length;
			});
		});
		compilation.hooks.statsPrinter.tap("CountOrigins", printer => {
			printer.hooks.print.for("chunk").tap("CountOrigins", chunk => {
				expect(chunk).not.toHaveProperty("origins");
				return `${chunk.names[0]} origins=${chunk.originCount}`;
			});
		});

		for (const { chunks } of [
			stats.toJson({ all: false, chunks: true }),
			stats.toJson({ chunks: true }, true)
		]) {
			const asyncChunk = chunks.find(chunk => chunk.names.includes("chunkB"));
			expect(asyncChunk.originCount).toBe(1);
			expect(asyncChunk).not.toHaveProperty("origins");
		}
		expect(stats.toString({ chunks: true })).toContain("chunkB origins=1");

		compilation.hooks.statsFactory.tap(
			{ name: "DisableOrigins", before: "DefaultStatsFactoryPlugin" },
			(_factory, options) => {
				options.chunkOrigins = false;
			}
		);
		const options = { all: false, chunks: true, chunkOrigins: true };
		const { chunks } = stats.toJson(options);
		const asyncChunk = chunks.find(chunk => chunk.names.includes("chunkB"));
		expect(asyncChunk.originCount).toBe(1);
		expect(asyncChunk).not.toHaveProperty("origins");
		expect(stats.toString(options)).toContain("chunkB origins=1");
	}
};
