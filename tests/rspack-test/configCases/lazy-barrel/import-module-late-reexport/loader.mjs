import { fileURLToPath } from "node:url";

const IMPORT_TIMEOUT = 10000;

async function importWithTimeout(loaderContext, request) {
	let timer;
	const timeout = new Promise((_, reject) => {
		timer = setTimeout(
			() => reject(new Error(`importModule(${request}) did not resolve`)),
			IMPORT_TIMEOUT,
		);
	});
	try {
		const { default: value } = await Promise.race([
			loaderContext.importModule(
				fileURLToPath(import.meta.resolve(request)),
			),
			timeout,
		]);
		return value;
	} finally {
		clearTimeout(timer);
	}
}

export default async function () {
	const entry = await importWithTimeout(this, "./entry.js");
	const late = await importWithTimeout(this, "./late.js");
	return `export default ${JSON.stringify({ entry, late })};`;
}
