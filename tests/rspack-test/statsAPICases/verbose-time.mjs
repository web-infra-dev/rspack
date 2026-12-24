/** @type {import('@rspack/test-tools').TStatsAPICaseConfig} */
export default {
	description: "should have time log when logging verbose",
	options(context) {
		return {
			incremental: false,
			context: context.getSource(),
			entry: "./fixtures/esm/abc",
			optimization: { inlineExports: false }
		};
	},
	async check(stats) {
		expect(
			stats
				?.toString({ all: false, logging: "verbose" })
		).toBeEquivalentStatsStringWith(`
			LOG from rspack.Compilation
			<t> build module graph: X ms
			<t> finish modules: X ms
			<t> seal: X ms
			<t> optimize dependencies: X ms
			<t> rebuild chunk graph: X ms
			<t> build chunk graph: X ms
			<t> optimize modules: X ms
			<t> optimize chunks: X ms
			<t> optimize tree: X ms
			<t> optimize chunk modules: X ms
			<t> module ids: X ms
			<t> chunk ids: X ms
			<t> assign runtime ids: X ms
			<t> optimize code generation: X ms
			<t> create module hashes: X ms
			<t> code generation: X ms
			<t> runtime requirements.modules: X ms
			<t> runtime requirements.chunks: X ms
			<t> runtime requirements.entries: X ms
			<t> runtime requirements: X ms
			<t> hashing: hash chunks: X ms
			<t> hashing: hash runtime chunks: X ms
			<t> hashing: process full hash chunks: X ms
			<t> hashing: X ms
			<t> create module assets: X ms
			<t> create chunk assets: X ms
			<t> process assets: X ms
			<t> after process assets: X ms
			<t> after seal: X ms

			LOG from rspack.Compiler
			<t> make hook: X ms
			<t> finish make hook: X ms
			<t> finish compilation: X ms
			<t> seal compilation: X ms
			<t> emitAssets: X ms

			LOG from rspack.EnsureChunkConditionsPlugin
			<t> ensure chunk conditions: X ms

			LOG from rspack.ModuleConcatenationPlugin
			<t> select relevant modules: X ms
			<t> index concatenation candidates: X ms
			<t> partition module runtimes: X ms
			<t> collect module importers: X ms
			<t> assign group roots: X ms
			<t> build concatenation groups: X ms
			<t> finalize concatenation groups: X ms
			<t> find modules to concatenate: X ms
			<t> record concatenation bailouts: X ms
			<t> prepare concatenated modules: X ms
			<t> register concatenated modules: X ms
			<t> update module and chunk graphs: X ms
			<t> concatenate modules: X ms

			LOG from rspack.RealContentHashPlugin
			<t> hash to asset names: X ms

			LOG from rspack.RemoveEmptyChunksPlugin
			<t> remove empty chunks: X ms

			LOG from rspack.SideEffectsFlagPlugin
			<t> prepare connections: X ms
			<t> find optimizable connections: X ms
			<t> do optimize connections: X ms
			<t> update connections: X ms
			    optimized 0 connections

			LOG from rspack.SplitChunksPlugin
			<t> prepare module data: X ms
			<t> prepare cache groups: X ms
			<t> process cache groups: X ms
			<t> ensure max size fit: X ms

			LOG from rspack.buildChunkGraph
			<t> prepare entrypoints: X ms
			<t> process queue: X ms
			<t> extend chunkGroup runtime: X ms
			    8 queue items processed (4 blocks)
			    0 chunk groups connected
			    0 chunk groups processed for merging (0 module sets)
			    0 chunk group info updated (0 already connected chunk groups reconnected)
		`);
	}
};
