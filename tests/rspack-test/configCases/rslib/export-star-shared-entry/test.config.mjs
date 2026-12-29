import { EventEmitter, once } from "node:events";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

export default {
	findBundle: () => [],
	async validate(stats, stderr, options) {
		const config = Array.isArray(options) ? options[0] : options;
		const file = join(config.output.path, "nested/index.mjs");
		expect(readFileSync(file, "utf8")).toContain('from "../shared.mjs"');
		const entry = await import(pathToFileURL(file).href);
		expect(entry.once).toBe(once);
		expect(entry.value).toBe(42);
		expect(new entry.Sub()).toBeInstanceOf(EventEmitter);
		expect(entry).not.toHaveProperty("default");
	}
};
