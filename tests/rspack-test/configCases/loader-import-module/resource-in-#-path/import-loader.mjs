export async function pitch(remainingRequest) {
	if (this.resourceQuery.startsWith("?resolve-round-trip=")) {
		const request = "./value.js?resolve-round-trip=a\0#b\0\0#fragment";
		const callbackResult = await new Promise((resolve, reject) => {
			this.resolve(this.context, request, (error, result) => {
				if (error) reject(error);
				else resolve(result);
			});
		});
		const resolvedRequests = {
			resolve: callbackResult,
			getResolve: await this.getResolve()(this.context, request),
			resolveSync: this._compiler.resolverFactory.get("normal")
				.resolveSync({}, this.context, request),
			moduleResource: this._module.resource
		};
		const results = {};
		for (const [method, resolved] of Object.entries(resolvedRequests)) {
			this.resource = resolved;
			const resource = {
				query: this.resourceQuery,
				fragment: this.resourceFragment
			};
			const { default: imported } = await this.importModule(`!!${resolved}`, {});
			results[method] = { resource, imported };
		}
		return `export default ${JSON.stringify(results)};`;
	}
	if (this.resourceQuery === "?rewrite") {
		this.resource = this.resource.replace("?rewrite", "?rewritten");
	}
	if (this.resourceQuery === "?zero-width-space") {
		this.resource = this.resource.replace("?zero-width-space", "?v=a\u200b#part");
	}
	if (this.resourceQuery.startsWith("?round-trip=")) {
		this.resourceQuery = "?round-trip=a\0b";
		this.resource = this.resource;
	}
	let request = this.resource;
	if (this.resourceQuery === "?with-loader") {
		const ident = "??inline\0options";
		if (!remainingRequest.includes(ident)) {
			throw new Error("Expected a literal NUL in remainingRequest");
		}
		request = remainingRequest.replace(ident, "??inline\0\0options");
	}
	const { default: value } = await this.importModule(`!!${request}`, {});
	return `export default ${JSON.stringify(value)};`;
}
