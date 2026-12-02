export default {
	validate({ stats }) {
		for (const build of stats) {
			const { compilation } = build;
			const { mangleExports } = compilation.options.optimization;
			const { modules } = build.toJson({ all: false, modules: true, usedExports: true });
			for (const [name, exportName] of [
				["first", "longValueName"],
				["second", "otherLongValue"],
				["then-first", "longValueName"],
				["then-second", "otherLongValue"]
			]) {
				const filename = compilation.outputOptions.chunkFilename.replace("[name]", name);
				const source = compilation.getAsset(filename).source.source().toString();
				const getter = new RegExp(String.raw`\b${exportName}["']?\s*:`);
				expect(getter.test(source)).toBe(!mangleExports);
				expect(modules.find(module => module.name === `./values.js?${name}`)?.usedExports).toEqual([exportName]);
			}
			if (!mangleExports) {
				expect(modules.find(module => module.name === "./then-value.js")?.usedExports).toEqual(["longValueName"]);
			}
		}
	}
};
