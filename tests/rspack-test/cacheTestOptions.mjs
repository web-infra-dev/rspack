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
		/^loader\/context-module$/,

		// ConsumeSharedModule rebuilds its fallback dependencies on restart, so
		// these cases cannot reach 100% module cache reuse while #16561 is reverted.
		/^assets\/shared-by-mf$/,
		/^chunk-ids\/stable-chunk-ids-with-duplicate-chunks$/,
		/^concatenate-modules\/consume-shared$/,
		/^container-1-0\/consume-module-mjs-default-export$/,
		/^container-1-5\/async-startup-static-import$/,
		/^container-1-5\/consume-shared-output-module-without-chunk-loading$/,
		/^container-1-5\/consume-shared-short-ranges$/,
		/^container-1-5\/consume-remote-loading$/,
		/^container-1-5\/container-entry-overridables$/,
		/^container-1-5\/declared-share-scopes$/,
		/^container-1-5\/exposed-overridables$/,
		/^container-1-5\/fallback-context$/,
		/^container-1-5\/manifest$/,
		/^container-1-5\/manifest-disable-assets-analyze$/,
		/^container-1-5\/manifest-entry-filter$/,
		/^container-1-5\/manifest-file-name$/,
		/^container-1-5\/manifest-import-usage$/,
		/^container-1-5\/manifest-layers$/,
		/^container-1-5\/manifest-prefix-singleton$/,
		/^container-1-5\/manifest-required-version-range$/,
		/^container-1-5\/manifest-shared-identity-compat$/,
		/^container-1-5\/manifest-transitive-requirements$/,
		/^container-1-5\/relative-layered-consume-issuer-context$/,
		/^container-1-5\/provide-sharing-extra-data$/,
		/^container-1-5\/remote-array-share-scope$/,
		/^container-1-5\/remove-unused-runtime-matrix$/,
		/^container-1-5\/runtime-plugin-with-params$/,
		/^container-1-5\/runtime-plugin-with-used-exports$/,
		/^container-1-5\/scalar-container-scope-binding$/,
		/^container-1-5\/share-strategy$/,
		/^container-1-5\/shared-module-id-collisions$/,
		/^container-1-5\/shared-request-defaults$/,
		/^container-1-5\/shared-identity$/,
		/^container-1-5\/tree-shaking-shared-infer-mode$/,
		/^container-1-5\/tree-shaking-shared-pnpm-versions$/,
		/^container-1-5\/tree-shaking-shared-prefix-exports$/,
		/^container-1-5\/tree-shaking-shared-request-origins$/,
		/^container-1-5\/tree-shaking-shared-server-mode$/,
		/^container\/container-entry-overridables$/,
		/^container\/eager-consumes$/,
		/^container\/exposed-overridables$/,
		/^resolve\/mf-by-dependency-esm$/,
		/^sharing\/consume-module-namespace$/,
		/^sharing\/consume-multiple-versions$/,
		/^sharing\/consume-fallback-resource-query$/,
		/^sharing\/consume-self-reference$/,
		/^sharing\/manifest-fallback-scope-shapes$/,
		/^sharing\/no-override-loaded$/,
		/^sharing\/share-multiple-versions$/,
		/^sharing\/share-plugin$/,
		/^sharing\/provide-discovered-during-add-include$/,
		/^sharing\/share-plugin-dual-mode$/,
		/^sharing\/share-plugin-monorepo$/,
		/^sharing\/share-plugin-secondary-entry-point$/,
		/^sharing\/tree-shaking-shared$/,
		/^sharing\/tree-shaking-shared-identities$/,
		/^sri\/lazy-consume-shared-fallback$/,
		/^sri\/mf$/,
		/^tree-shaking\/side-effects-consume-shared$/,

		// One codeGeneration lookup of a remote with an internal entry is never reused.
		/^container-1-5\/mf-remote-internal-fallback$/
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
			"new-cache",
			source,
			name,
			".cache"
		)
	};
}
