import { defineConfig } from "@rspack/cli";

export default defineConfig({
  externals: { "fs-promises": ["module fs", "promises"] },
  optimization: {
    splitChunks: {
      cacheGroups: {
        shared: {
          test: /dep\.js$/,
          name: "shared",
          enforce: true,
        },
      },
    },
  },
});
