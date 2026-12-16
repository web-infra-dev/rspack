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
		compilation.hooks.statsFactory.tap("CountOrigins", (factory, options) => {
			factory.hooks.extract.for("compilation").tap(
				{ name: "DisableOriginsDuringExtraction", stage: -1 },
				() => {
					options.chunkOrigins = false;
				}
			);
			factory.hooks.extract.for("chunk").tap("CountOrigins", (object, data) => {
				object.originCount = data.origins.length;
			});
		});
		const options = { all: false, chunks: true, chunkOrigins: true };
		const getAsyncChunk = result =>
			result.chunks.find(chunk => chunk.names.includes("chunkB"));
		expect(getAsyncChunk(stats.toJson(options)).originCount).toBe(1);
		expect(stats.toString(options)).toContain("chunkB.js");

		compilation.hooks.statsPrinter.tap("CountOrigins", printer => {
			printer.hooks.print.for("chunk").tap("CountOrigins", chunk => {
				expect(chunk).not.toHaveProperty("origins");
				return `${chunk.names[0]} origins=${chunk.originCount}`;
			});
		});

		for (const result of [
			stats.toJson({ all: false, chunks: true }),
			stats.toJson({ chunks: true }, true)
		]) {
			const asyncChunk = getAsyncChunk(result);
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
		const asyncChunk = getAsyncChunk(stats.toJson(options));
		expect(asyncChunk.originCount).toBe(1);
		expect(asyncChunk).not.toHaveProperty("origins");
		expect(stats.toString(options)).toContain("chunkB origins=1");
	}
};
