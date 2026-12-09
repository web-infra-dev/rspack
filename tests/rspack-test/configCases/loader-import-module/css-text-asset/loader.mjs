/** @type {import("@rspack/core").LoaderDefinitionFunction} */
export default async function (source) {
	const mod = await this.importModule("./style.css");
	const css = mod.default ?? mod;
	const { expectedPrefix = "" } = this.getOptions();
	return `const css = ${JSON.stringify(css)};\nconst expectedPrefix = ${JSON.stringify(expectedPrefix)};\n${source}`;
}
