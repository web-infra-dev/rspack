export default async function () {
	const timeout = new Promise((_, reject) => {
		setTimeout(() => reject(new Error("importModule did not finish")), 10000).unref();
	});
	const modules = await Promise.race([
		Promise.all([this.importModule("./use-foo.js"), this.importModule("./use-bar.js")]),
		timeout,
	]);
	return `export default ${JSON.stringify(modules.map((m) => m.default))};`;
}
