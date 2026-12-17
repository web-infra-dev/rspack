import path from "node:path";
import { describeByWalk, createCacheCase } from "@rspack/test-tools";

const source = path.join(import.meta.dirname, "cacheCases");

describeByWalk(
	import.meta.filename,
	(name, src, dist) => {
		const temp = path.join(
			import.meta.dirname,
			"js",
			"temp",
			"cache",
			"cacheCases",
			path.relative(source, src)
		);
		createCacheCase(name, src, dist, "async-node", temp);
	},
	{
		source,
		dist: path.join(import.meta.dirname, "js", "cache", "cacheCases")
	}
);
