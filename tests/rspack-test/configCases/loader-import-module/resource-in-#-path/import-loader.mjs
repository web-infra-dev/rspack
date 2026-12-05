export async function pitch(remainingRequest) {
	if (this.resourceQuery === "?rewrite") {
		this.resource = this.resource.replace("?rewrite", "?rewritten");
	}
	const request = this.resourceQuery === "?with-loader" ? remainingRequest : this.resource;
	const { default: value } = await this.importModule(`!!${request}`, {});
	return `export default ${JSON.stringify(value)};`;
}
