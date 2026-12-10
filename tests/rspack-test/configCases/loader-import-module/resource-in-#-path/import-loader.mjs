export async function pitch(remainingRequest) {
	if (this.resourceQuery === "?rewrite") {
		this.resource = this.resource.replace("?rewrite", "?rewritten");
	}
	if (this.resourceQuery.startsWith("?round-trip=")) {
		this.resource = this.resource;
	}
	const request = this.resourceQuery === "?with-loader" ? remainingRequest : this.resource;
	const { default: value } = await this.importModule(`!!${request}`, {});
	return `export default ${JSON.stringify(value)};`;
}
