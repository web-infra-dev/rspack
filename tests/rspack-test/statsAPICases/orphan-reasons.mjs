/** @type {import('@rspack/test-tools').TStatsAPICaseConfig} */
export default {
	description: "should filter orphan reasons before returning the default native stats",
	options(context) {
		return {
			context: context.getSource(),
			entry: "./fixtures/esm/abc",
			mode: "production",
			optimization: {
				concatenateModules: true,
				inlineExports: false,
				minimize: false
			}
		};
	},
	check(stats) {
		const compilation = stats.compilation;
		const innerStats = compilation.__internal_getInner().getStats();
		const options = {
			all: false,
			modules: true,
			nestedModules: true,
			chunks: true,
			chunkModules: true,
			reasons: true
		};
		const normalized = {
			...compilation.createStatsOptions(options, {}),
			orphanModules: undefined
		};

		const moduleReasons = (modules = []) =>
			modules.flatMap(module => [
				...(module.commonAttributes.reasons ?? []),
				...moduleReasons(module.modules)
			]);
		const reasons = ({ modules, chunks }) => [
			...moduleReasons(modules),
			...chunks.flatMap(chunk => moduleReasons(chunk.modules))
		];

		const allReasons = reasons(innerStats.toJson(normalized));
		expect(allReasons.some(reason => reason.moduleChunks === 0)).toBe(true);
		expect(allReasons.some(reason => reason.moduleChunks === undefined)).toBe(true);
		expect(reasons(innerStats.toJson({ ...normalized, orphanModules: true }))).toEqual(allReasons);
		expect(reasons(innerStats.toJson({ ...normalized, orphanModules: false }))).toEqual(
			allReasons.filter(reason => reason.moduleChunks !== 0)
		);

		const nativePrototype = Object.getPrototypeOf(innerStats);
		const toJson = nativePrototype.toJson;
		const observed = [];
		nativePrototype.toJson = function (options) {
			observed.push(options.orphanModules);
			return toJson.call(this, options);
		};
		try {
			const excludeOrphans = { ...options, orphanModules: false, reasonsSpace: 1 };
			const includeOrphans = { ...options, orphanModules: true };
			const filtered = stats.toJson(excludeOrphans);
			const complete = stats.toJson(includeOrphans);

			compilation.hooks.statsFactory.tap("ForceStatsFactory", () => {});
			expect(stats.toJson(excludeOrphans)).toEqual(filtered);
			expect(stats.toJson(includeOrphans)).toEqual(complete);
			expect(typeof stats.toString(excludeOrphans)).toBe("string");
			expect(observed).toEqual([false, true, undefined, undefined, undefined]);
		} finally {
			nativePrototype.toJson = toJson;
		}
	}
};
