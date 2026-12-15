import { readdirSync } from "node:fs";

it("should read webpackChunkName after a template literal request", async () => {
	const name = "a";
	const modules = await Promise.all([
		// prettier-ignore
		import(`./chunk?tpl-after` /* webpackChunkName: "tpl-after" */),
		// prettier-ignore
		import(`./tpl/${name}.js` /* webpackChunkName: "tpl-context" */),
		import(/* webpackChunkName: "tpl-before" */ `./chunk?tpl-before`),
		// prettier-ignore
		import("./chunk?quoted-after" /* webpackChunkName: "quoted-after" */)
	]);

	expect(modules.map(({ c }) => c)).toEqual(["ok", "a", "ok", "ok"]);
	expect(readdirSync(__dirname)).toEqual(
		expect.arrayContaining([
			"tpl-after.js",
			"tpl-context0.js",
			"tpl-before.js",
			"quoted-after.js"
		])
	);
});
