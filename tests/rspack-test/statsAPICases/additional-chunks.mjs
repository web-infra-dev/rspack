/** @type {import('@rspack/test-tools').TStatsAPICaseConfig} */
export default {
	description: "should contain additional chunks",
	options(context) {
		return {
			context: context.getSource(),
			entry: {
				entryA: "./fixtures/a",
				entryB: "./fixtures/chunk-b"
			}
		};
	},
	async check(stats) {
		expect(
			stats.toJson({
				all: false,
				errorsCount: true,
				chunkGroups: true
			})
		).toMatchInlineSnapshot(`
			Object {
			  errorsCount: 0,
			  namedChunkGroups: Object {
			    chunkB: Object {
			      assets: Array [
			        Object {
			          name: chunkB.js,
			          size: 128,
			        },
			      ],
			      assetsSize: 128,
			      auxiliaryAssets: undefined,
			      auxiliaryAssetsSize: undefined,
			      childAssets: undefined,
			      children: undefined,
			      chunks: Array [
			        d,
			      ],
			      filteredAssets: 0,
			      name: chunkB,
			    },
			    entryA: Object {
			      assets: Array [
			        Object {
			          name: entryA.js,
			          size: 193,
			        },
			      ],
			      assetsSize: 193,
			      auxiliaryAssets: undefined,
			      auxiliaryAssetsSize: undefined,
			      childAssets: undefined,
			      children: undefined,
			      chunks: Array [
			        l,
			      ],
			      filteredAssets: 0,
			      name: entryA,
			    },
			    entryB: Object {
			      assets: Array [
			        Object {
			          name: entryB.js,
			          size: 3001,
			        },
			      ],
			      assetsSize: 3001,
			      auxiliaryAssets: undefined,
			      auxiliaryAssetsSize: undefined,
			      childAssets: undefined,
			      children: undefined,
			      chunks: Array [
			        j,
			      ],
			      filteredAssets: 0,
			      name: entryB,
			    },
			  },
			}
		`);
	}
};
