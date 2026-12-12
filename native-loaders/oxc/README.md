# Native oxc loader for Rspack

The package exports an absolute path to a standalone dynamic library. Use it with a native-loader-enabled Rspack binding. Oxc 0.160.0 runs in the Rust loader runner and infers JS, JSX, TS or TSX from the filename. Set `lang` to override the syntax, `target` to lower syntax for a target such as `es2020`, and `jsx` to configure `runtime`, `importSource` or `development`. Development JSX defaults to the compiler mode. Install the JSX runtime and, for transforms that emit Oxc helper imports, `@oxc-project/runtime` in the consuming application.

```js
import oxcLoaderPath from '@rspack/native-oxc-loader';

export default {
  module: {
    rules: [
      {
        test: /\.[jt]sx?$/,
        use: [
          { loader: 'native:' + oxcLoaderPath, options: { target: 'es2020' } },
        ],
      },
    ],
  },
};
```

## Build the packages

From the repository root, run the following commands on the target platform. Cargo builds Oxc separately from the Rspack binding. The pack script produces the main npm tarball and its matching platform tarball under `native-loaders/oxc/dist`.

```sh
cargo build --release --locked --manifest-path native-loaders/oxc/Cargo.toml
node native-loaders/oxc/scripts/pack.mjs
```

Install both tarballs together to test a local build. Published packages use platform-specific optional dependencies. The package selects x64 or arm64 on macOS, Windows MSVC, and Linux GNU or musl. Each platform package must be built on its matching target.

## Measure the loader paths

Install both tarballs and `oxc-transform@0.160.0` in a separate fixture directory. From that directory, run `node /path/to/rspack/native-loaders/oxc/scripts/benchmark.mjs` with `RSPACK_CORE` pointing to the built core's `packages/rspack/dist/index.js`. The default fixture contains 512 TypeScript modules. Each sample starts a fresh compiler with compilation caching disabled, then changes one module in watch mode. The script compares the exports, transformed module sources and source maps across native, synchronous JavaScript and JS worker paths. `ROUNDS` and `MODULES` control the sample count and fixture size.

The SDK is in [rspack_native_loader_sdk](../../crates/rspack_native_loader_sdk/src/lib.rs). A Rust loader implements `Loader::new` and `Loader::transform` and exports its entry point with `register_loader!`. Other languages can implement the [C header](../../crates/rspack_native_loader_sdk/include/rspack_loader.h). Keep the plugin and its dependencies self-contained. A call borrows its inputs until the synchronous transform returns. The host copies output and diagnostics inside callbacks. A plugin instance may serve concurrent calls and receives `deinit` after its last use.
