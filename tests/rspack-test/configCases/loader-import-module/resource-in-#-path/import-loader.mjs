export async function pitch() {
	this.resource = this.resource;
	const { default: value } = await this.importModule(`!!${this.resource}`, {});
	return `export default ${JSON.stringify(value)};`;
}
