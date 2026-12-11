import one from "./one.css";
import two from "./two.css";
import mapped from "./mapped.css";
import fromLess from "./style.less";
import withImports from "./with-imports.css";

const inlineMap = (text) => {
	const match =
		/sourceMappingURL=data:application\/json;charset=utf-8;base64,([A-Za-z0-9+/=]+)/.exec(
			text
		);
	expect(match).not.toBe(null);
	return JSON.parse(__NodeBuffer.from(match[1], "base64").toString("utf8"));
};

if (DEVTOOL === "inline-source-map") {
	it("should give each module its own map, not the one beside it", () => {
		expect(one).toContain(".a{color:red;margin:10px}");
		expect(two).toContain(".a{color:red;margin:10px}");
		expect(inlineMap(one).sources).toEqual([
			expect.stringMatching(/one\.css(?:\||$)/)
		]);
		expect(inlineMap(two).sources).toEqual([
			expect.stringMatching(/two\.css(?:\||$)/)
		]);
		expect(inlineMap(one).sources).not.toEqual(inlineMap(two).sources);
	});

	it("should map the minified text back to the original CSS", async () => {
		const map = inlineMap(one);
		expect(map.sourcesContent).toEqual([
			".a {\n\tcolor : red ;\n\tmargin : 10px 10px 10px 10px ;\n}\n"
		]);
		expect(map.mappings.length).toBeGreaterThan(0);

		const mappedMap = inlineMap(mapped);
		expect(mapped).toContain(".a{color:red}.b{margin:10px}");
		expect(mappedMap.sources).toEqual([
			expect.stringMatching(/mapped\.css(?:\||$)/)
		]);
		expect(mappedMap.sourcesContent[0]).toContain("#ff0000");

		await __SourceMapConsumer.with(mappedMap, null, (consumer) => {
			expect(consumer.originalPositionFor({ line: 1, column: 0 })).toMatchObject(
				{
					line: 1,
					column: 0
				}
			);
			expect(
				consumer.originalPositionFor({ line: 1, column: 13 })
			).toMatchObject({
				line: 5,
				column: 0
			});
		});
	});

	it("should compose an upstream loader source map into the minified embedded CSS map", async () => {
		expect(fromLess).toContain(".less-box{color:red;margin:10px}");
		const map = inlineMap(fromLess);
		expect(map.sources).toEqual([expect.stringMatching(/style\.less$/)]);
		expect(map.sourcesContent[0]).toContain("@brand-color");
		expect(map.mappings.length).toBeGreaterThan(0);

		await __SourceMapConsumer.with(map, null, (consumer) => {
			expect(consumer.originalPositionFor({ line: 1, column: 0 })).toMatchObject(
				{
					line: 3,
					column: 0
				}
			);
		});
	});

	it("should preserve source maps across @import sub-stylesheets when minified", () => {
		expect(withImports).toContain(
			".imported{background-color:#00f}.parent{color:#0f0}"
		);
		const map = inlineMap(withImports);
		expect(map.sources).toEqual([
			expect.stringMatching(/imported\.css(?:\||$)/),
			expect.stringMatching(/with-imports\.css(?:\||$)/)
		]);
		expect(map.mappings.length).toBeGreaterThan(0);
	});
} else if (DEVTOOL === "inline-nosources-source-map") {
	it("should minify and strip sourcesContent for inline-nosources-source-map", () => {
		expect(one).toContain(".a{color:red;margin:10px}");
		const map = inlineMap(one);
		expect(map.sources).toEqual([expect.stringMatching(/one\.css(?:\||$)/)]);
		expect(map.sourcesContent).toBeUndefined();
		expect(map.mappings.length).toBeGreaterThan(0);
	});
} else {
	it("should minify without embedding an inline data URI map for external devtool", () => {
		expect(one).toBe(".a{color:red;margin:10px}");
		expect(two).toBe(".a{color:red;margin:10px}");
		expect(mapped).toBe(".a{color:red}.b{margin:10px}");
		expect(fromLess).toBe(".less-box{color:red;margin:10px}");
		expect(withImports).toBe(
			".imported{background-color:#00f}.parent{color:#0f0}"
		);
		expect(one).not.toContain("sourceMappingURL");
	});
}
