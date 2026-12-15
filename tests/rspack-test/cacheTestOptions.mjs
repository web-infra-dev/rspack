import path from "node:path";

const excludes = {
	normal: [
		// Concurrent factorization with and without inline coffee-loader makes
		// NormalModule.user_request (and named module ids) non-deterministic;
		// see #17105.
		/^loaders\/coffee-loader$/
	],
	config: [
		// Concurrent factorization with inline/matchResource requests makes
		// NormalModule.user_request (and named module ids) non-deterministic;
		// see #17105.
		/^asset\/inline-module-type$/,

		// Existing bundle/compiler assertions fail in the compatibility suite.
		/^loader\/context-module$/
	]
};

export function getCacheTestOptions(type, src) {
	// Persistent cache suites are disabled for WASM in rstack.config.mts.
	if (process.env.WASM) return;

	const source = `${type}Cases`;
	const name = path
		.relative(path.join(import.meta.dirname, source), src)
		.replace(/\\/g, "/");
	const category = name.split("/")[0];
	if (
		excludes[type].some(exclude => exclude.test(category) || exclude.test(name))
	) {
		return;
	}

	return {
		directory: path.join(
			import.meta.dirname,
			"js",
			"temp",
			"cache",
			source,
			name,
			".cache"
		)
	};
}
