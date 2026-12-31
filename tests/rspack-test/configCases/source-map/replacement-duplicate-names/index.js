import fs from "node:fs";
import { SourceMapConsumer } from "source-map";
import { run } from "./mapped.js";

it("should keep the original name of replaced code when names are duplicated", async () => {
	expect(run()).toBe("foo");

	const marker = "/* call */ ";
	const lines = fs.readFileSync(__filename, "utf-8").split("\n");
	const map = JSON.parse(fs.readFileSync(`${__filename}.map`, "utf-8"));
	const line = lines.findIndex(text => text.includes(`=> ${marker}`));
	const column = lines[line].indexOf(marker) + marker.length;

	await SourceMapConsumer.with(map, null, consumer => {
		expect(
			consumer.originalPositionFor({ line: line + 1, column })
		).toMatchObject({ line: 2, column: 7, name: "foo" });
	});
});
