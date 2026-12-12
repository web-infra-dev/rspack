import { fileURLToPath } from "node:url";

export default async function () {
	const { default: value } = await this.importModule(
		fileURLToPath(import.meta.resolve("./theme.js")),
	);
	return `export default ${JSON.stringify(value)};`;
}
