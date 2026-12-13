import a from 'data:text/javascript,export default "a";';
import b from "data:text/javascript,export default 'b';";
import c from "data:text/javascript,export default `c`;";
import readMeta from 'data:text/javascript,export default function read(key = "url") { const { [key]: value } = import.meta; return value; }';
import "data:text/css,.red{color: red;}";
import "./index.css";
import inlineSvg from 'data:image/svg+xml,<svg xmlns="http://www.w3.org/2000/svg"></svg>';

const p = Promise.all([
	import('data:text/javascript,globalThis.d = "d";'),
	import("data:text/javascript,globalThis.e = 'e';"),
	import("data:text/javascript,globalThis.f = `f`;"),
])

it("data imports", async () => {
	const fs = require("node:fs");
	const path = require("node:path");
	await p;
	expect(a).toBe("a");
	expect(b).toBe("b");
	expect(c).toBe("c");
	expect(readMeta()).toContain('data:text/javascript,export default function read(key = "url")');
	expect(readMeta("webpack")).toBe(5);

	expect(
		fs.readFileSync(path.resolve(__dirname, "bundle0.css"), "utf-8")
	).toMatchFileSnapshotSync(path.join(__SNAPSHOT__, 'bundle0.css.txt'));
	expect(inlineSvg).toBe(
		'data:image/svg+xml,<svg xmlns="http://www.w3.org/2000/svg"></svg>'
	);
});
