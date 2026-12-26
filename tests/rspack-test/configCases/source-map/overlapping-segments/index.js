const fs = require("fs");
const path = require("path");
const { SourceMapConsumer } = require("source-map");

require("./mapped.js");

async function getSegments(file) {
	const filename = path.join(__dirname, file);
	const lines = fs.readFileSync(filename, "utf-8").split("\n");
	const map = JSON.parse(fs.readFileSync(`${filename}.map`, "utf-8"));
	const start = lines.indexOf("globalThis.mapped = 1;") + 1;
	expect(start).toBeGreaterThan(0);

	const segments = [];
	await SourceMapConsumer.with(map, null, consumer => {
		consumer.eachMapping(mapping => {
			const line = mapping.generatedLine - start;
			if (line === 0 || line === 1) {
				segments.push([
					line,
					mapping.generatedColumn,
					mapping.originalLine,
					mapping.originalColumn
				]);
			}
		});
	});
	return segments;
}

it("should only keep the segments that cover text", async () => {
	expect(globalThis.mapped).toBe(2);

	const expected = [
		[0, 0, 1, 5],
		[1, 0, 2, 0]
	];
	expect(await getSegments("bundle0.js")).toEqual(expected);
	expect(await getSegments("other.js")).toEqual(expected);
});
