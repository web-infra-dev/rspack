import fs from "node:fs";
import { SourceMapConsumer } from "source-map";
import "./first/vendor.js";
import "./second/vendor.js";

const code = fs.readFileSync(__filename, "utf-8");
const map = JSON.parse(fs.readFileSync(__filename + ".map", "utf-8"));

it("should keep virtual sources relative to their package directories", () => {
	for (const file of ["index.ts", "other.ts"]) {
		const sources = map.sources.filter(source => source.endsWith(`/src/${file}`));
		expect(sources).toEqual(expect.arrayContaining([
			expect.stringContaining("///./first/"),
			expect.stringContaining("///./second/")
		]));
	}
});

it("should map identical virtual URLs in different packages to their own source content", async () => {
	await SourceMapConsumer.with(map, null, consumer => {
		for (const vendor of ["first", "second"]) {
			for (const bundler of ["Webpack", "Rspack"]) {
				const marker = `__${vendor}${bundler}`;
				const offset = code.indexOf(marker);
				expect(offset).toBeGreaterThanOrEqual(0);
				const lines = code.slice(0, offset).split("\n");
				const { source } = consumer.originalPositionFor({
					line: lines.length,
					column: lines.at(-1).length
				});
				expect(consumer.sourceContentFor(source)).toContain(marker);
			}
		}
	});
});
