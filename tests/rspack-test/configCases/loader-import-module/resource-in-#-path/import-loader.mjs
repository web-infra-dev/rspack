export async function pitch() {
	this.resource = this.resource;
	let request = `!!${this.resource}`;
	if (this.resourceQuery === "?match-resource") {
		this.resourceQuery = "";
		request = `${this.resource}.virtual!=!./value.js`;
	}
	const { default: value } = await this.importModule(request, {});
	return `export default ${JSON.stringify(value)};`;
}
