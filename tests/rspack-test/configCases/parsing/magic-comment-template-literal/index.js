import { readdirSync } from "node:fs";

function load(name) {
	return import(
		`./dir/${name}` /* webpackMode: "lazy-once", webpackChunkName: "tpl-ctx-after" */
	);
}

it("should support magic comments after template-literal import() paths", async () => {
	const modules = await Promise.all([
		import("./a" /* webpackChunkName: "quoted-after" */),
		import(`./b` /* webpackChunkName: "tpl-after" */),
		import(/* webpackChunkName: "tpl-before" */ `./c`),
		import(`./${"dir"}/d` /* webpackChunkName: "tpl-subst-tail-after" */),
		load("e")
	]);

	expect(modules.map(m => m.default)).toEqual(["a", "b", "c", "d", "e"]);
	expect(readdirSync(__dirname)).toEqual(
		expect.arrayContaining([
			"quoted-after.js",
			"tpl-after.js",
			"tpl-before.js",
			"tpl-subst-tail-after.js",
			"tpl-ctx-after.js"
		])
	);
});
