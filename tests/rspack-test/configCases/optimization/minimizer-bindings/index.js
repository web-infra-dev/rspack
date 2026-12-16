import { current, inc } from "./counter";

it("keeps the receiver, live binding, shorthand and dynamic import", async () => {
	const before = { current };
	expect(inc()).toBeUndefined();
	expect(before.current).toBe(0);
	expect(current).toBe(1);
	const { read } = await import("./lazy");
	expect(read()).toEqual({ current: 1, label: "🌍变量" });
});

it("keeps license text and maps the lazy return to its original source", () => {
	const fs = require("node:fs");
	const path = require("node:path");
	const { SourceMap } = require("node:module");
	const readFile = name => fs.readFileSync(path.join(__dirname, name), "utf8");
	expect(readFile("bundle0.js.LICENSE.txt")).toContain("@license example");
	const filename = fs.readdirSync(__dirname).find(name => {
		if (!name.endsWith(".js.map")) return false;
		return JSON.parse(readFile(name)).sources.some(source => source.endsWith("/lazy.js"));
	});
	const raw = JSON.parse(readFile(filename));
	const code = readFile(filename.slice(0, -4));
	const index = code.indexOf("return");
	expect(index).toBeGreaterThan(-1);
	const prefix = code.slice(0, index).split("\n");
	const mapping = new SourceMap(raw).findEntry(prefix.length - 1, prefix.at(-1).length);
	expect(mapping.originalSource).toMatch(/\/lazy\.js$/);
	expect(raw.sourcesContent[raw.sources.indexOf(mapping.originalSource)].split("\n")[mapping.originalLine]).toContain("🌍变量");
});
