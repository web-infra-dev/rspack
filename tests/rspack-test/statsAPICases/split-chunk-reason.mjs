/** @type {import("@rspack/test-tools").TStatsAPICaseConfig} */
export default {
	description: "should keep the original split reason on every maxSize part",
	options(context) {
		return {
			context: context.getSource(),
			mode: "production",
			entry: "./fixtures/abc.js",
			optimization: {
				splitChunks: {
					chunks: "all",
					minSize: 0,
					cacheGroups: {
						letters: {
							test: /[\\/]fixtures[\\/][abc]\.js$/,
							name: "letters",
							enforce: true,
							maxSize: 70
						}
					}
				}
			}
		};
	},
	check(stats) {
		const reason = "split chunk (cache group: letters) (name: letters)";
		const chunks = [...stats.compilation.chunks];
		const parts = chunks.filter(c => c.name?.startsWith("letters-"));
		expect(parts.length).toBeGreaterThan(1);
		expect(chunks.find(c => c.name === "main").chunkReason).toBeUndefined();
		for (const chunk of parts) {
			expect(chunk.chunkReason).toBe(reason);
		}
		const read = () => stats.toJson({ all: false, chunks: true }).chunks
			.filter(c => c.names[0]?.startsWith("letters-"))
			.map(c => c.reason);
		expect(read()).toEqual(parts.map(() => reason));
		expect(read()).toEqual(parts.map(() => reason));
	}
};
