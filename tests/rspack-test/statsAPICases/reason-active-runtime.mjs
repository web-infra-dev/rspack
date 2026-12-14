/** @type {import("@rspack/test-tools").TStatsAPICaseConfig} */
export default {
	description: "should report reason activity for each chunk runtime",
	options(context) {
		return {
			context: context.getSource(),
			mode: "production",
			devtool: false,
			entry: {
				a: "./fixtures/reason-active-runtime/a",
				b: "./fixtures/reason-active-runtime/b"
			},
			optimization: {
				chunkIds: "named",
				concatenateModules: false,
				innerGraph: true,
				usedExports: true,
				splitChunks: false,
				minimize: false
			}
		};
	},
	check(stats) {
		const options = {
			all: false,
			chunks: true,
			chunkModules: true,
			reasons: true,
			ids: true,
			dependentModules: true,
			orphanModules: true
		};
		const checkReasons = json => {
			for (const [id, expected] of [
				["a", { 2: true, 3: false }],
				["b", { 2: false, 3: true }]
			]) {
				const chunk = json.chunks.find(chunk => chunk.id === id);
				expect(chunk.runtime).toEqual([id]);
				const target = chunk.modules.find(module =>
					module.identifier?.endsWith("target.js")
				);
				const activity = Object.fromEntries(
					target.reasons
						.filter(reason => reason.type === "esm import specifier")
						.map(reason => [reason.loc.split(":")[0], reason.active])
				);
				expect(activity).toEqual(expected);
			}
		};
		const fastJson = stats.toJson(options);
		checkReasons(fastJson);
		const allModulesOptions = { ...options, modules: true };
		const allModulesJson = stats.toJson(allModulesOptions);
		checkReasons(allModulesJson);
		const rows = allModulesJson.chunks.map(chunk =>
			chunk.modules.find(module => module.identifier?.endsWith("target.js"))
		);
		const origin = allModulesJson.modules.find(module =>
			module.identifier?.endsWith("router.js")
		);
		expect(origin).toBeDefined();
		for (const row of rows) {
			const imports = row.reasons.filter(r => r.type === "esm import specifier");
			expect(imports).toHaveLength(2);
			for (const reason of imports) {
				expect(reason.moduleIdentifier).toBe(origin.identifier);
				expect(reason.moduleName).toBe(origin.name);
				expect(reason.moduleId).toBe(origin.id);
			}
		}
		expect(rows[0]).not.toBe(rows[1]);
		expect(rows[0].sizes).not.toBe(rows[1].sizes);
		expect(rows[0].reasons).not.toBe(rows[1].reasons);
		const compilation = stats.compilation;
		const raw = compilation.__internal_getInner().getStats().toJson(
			compilation.createStatsOptions(allModulesOptions, {})
		);
		const { moduleRowOffsets, snapshotIndices, reasonViewIds } = raw.moduleData;
		const targetSnapshot = raw.modules.findIndex(module =>
			module.identifier?.endsWith("target.js")
		);
		const topModuleCount = moduleRowOffsets[1];
		expect(targetSnapshot).toBeGreaterThanOrEqual(0);
		expect(targetSnapshot).toBeLessThan(topModuleCount);
		const chunkViews = ["a", "b"].map(id => {
			const { moduleListId } = raw.chunks.find(chunk => chunk.id === id);
			const start = moduleRowOffsets[moduleListId - 1];
			const end = moduleRowOffsets[moduleListId];
			const listOffset = snapshotIndices
				.subarray(start - topModuleCount, end - topModuleCount)
				.indexOf(targetSnapshot);
			expect(listOffset).toBeGreaterThanOrEqual(0);
			return reasonViewIds[start + listOffset];
		});
		expect(new Set([reasonViewIds[targetSnapshot], ...chunkViews]).size).toBe(3);
		const limitedOptions = { ...options, reasonsSpace: 2, ids: false };
		const limitedJson = stats.toJson(limitedOptions);
		compilation.hooks.statsFactory.intercept({ call() {} });
		const hookedJson = stats.toJson(options);
		checkReasons(hookedJson);
		expect(fastJson).toStrictEqual(hookedJson);
		expect(JSON.stringify(fastJson)).toBe(JSON.stringify(hookedJson));
		expect(allModulesJson).toStrictEqual(stats.toJson(allModulesOptions));
		expect(limitedJson).toStrictEqual(stats.toJson(limitedOptions));
	}
};
