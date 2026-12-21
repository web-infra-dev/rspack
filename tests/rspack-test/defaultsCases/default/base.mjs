/** @type {import('@rspack/test-tools').TDefaultsCaseConfig} */
export default {
	description: "cache true",
	options: () => ({}),
	diff: (_, defaults) =>
		defaults.toMatchInlineSnapshot(`
			Object {
			  amd: undefined,
			  bail: false,
			  cache: false,
			  context: <TEST_ROOT>,
			  dependencies: undefined,
			  devServer: undefined,
			  devtool: false,
			  entry: Object {
			    main: Object {
			      import: Array [
			        ./src,
			      ],
			    },
			  },
			  experiments: Object {
			    asyncWebAssembly: true,
			    buildHttp: undefined,
			    deferImport: false,
			    futureDefaults: false,
			    pureFunctions: false,
			    runtimeMode: webpack,
			    sourceImport: false,
			    useInputFileSystem: false,
			  },
			  externals: undefined,
			  externalsPresets: Object {
			    electron: false,
			    electronMain: false,
			    electronPreload: false,
			    electronRenderer: false,
			    node: false,
			    nwjs: false,
			    web: true,
			  },
			  externalsType: var,
			  ignoreWarnings: undefined,
			  incremental: Object {
			    buildChunkGraph: true,
			    buildModuleGraph: true,
			    chunkAsset: true,
			    chunkIds: true,
			    chunksHashes: true,
			    chunksRuntimeRequirements: true,
			    emitAssets: true,
			    finishModules: true,
			    moduleIds: true,
			    modulesCodegen: true,
			    modulesHashes: true,
			    modulesRuntimeRequirements: true,
			    optimizeChunkModules: true,
			    optimizeDependencies: true,
			    silent: true,
			  },
			  infrastructureLogging: Object {},
			  lazyCompilation: false,
			  loader: Object {
			    environment: Object {
			      arrowFunction: true,
			      asyncFunction: true,
			      bigIntLiteral: true,
			      computedProperty: true,
			      const: true,
			      destructuring: true,
			      document: true,
			      dynamicImport: undefined,
			      dynamicImportInWorker: undefined,
			      forOf: true,
			      globalThis: undefined,
			      importMetaDirnameAndFilename: undefined,
			      logicalAssignment: false,
			      methodShorthand: true,
			      module: undefined,
			      nodePrefixForCoreModules: true,
			      optionalChaining: true,
			      spread: true,
			      symbol: true,
			      templateLiteral: true,
			      topLevelAwait: true,
			    },
			    target: web,
			  },
			  mode: none,
			  module: Object {
			    defaultRules: Array [
			      Object {
			        mimetype: application/node,
			        type: javascript/auto,
			      },
			      Object {
			        test: /\\\\\\.json\\$/,
			        type: json,
			      },
			      Object {
			        mimetype: application/json,
			        type: json,
			      },
			      Object {
			        resolve: Object {
			          byDependency: Object {
			            esm: Object {
			              fullySpecified: true,
			            },
			          },
			        },
			        test: /\\\\\\.mjs\\$/,
			        type: javascript/esm,
			      },
			      Object {
			        descriptionData: Object {
			          type: module,
			        },
			        resolve: Object {
			          byDependency: Object {
			            esm: Object {
			              fullySpecified: true,
			            },
			          },
			        },
			        test: /\\\\\\.js\\$/,
			        type: javascript/esm,
			      },
			      Object {
			        test: /\\\\\\.cjs\\$/,
			        type: javascript/dynamic,
			      },
			      Object {
			        descriptionData: Object {
			          type: commonjs,
			        },
			        test: /\\\\\\.js\\$/,
			        type: javascript/dynamic,
			      },
			      Object {
			        mimetype: Object {
			          or: Array [
			            text/javascript,
			            application/javascript,
			          ],
			        },
			        resolve: Object {
			          byDependency: Object {
			            esm: Object {
			              fullySpecified: true,
			            },
			          },
			        },
			        type: javascript/esm,
			      },
			      Object {
			        rules: Array [
			          Object {
			            descriptionData: Object {
			              type: module,
			            },
			            resolve: Object {
			              fullySpecified: true,
			            },
			          },
			        ],
			        test: /\\\\\\.wasm\\$/,
			        type: webassembly/async,
			      },
			      Object {
			        mimetype: application/wasm,
			        rules: Array [
			          Object {
			            descriptionData: Object {
			              type: module,
			            },
			            resolve: Object {
			              fullySpecified: true,
			            },
			          },
			        ],
			        type: webassembly/async,
			      },
			      Object {
			        dependency: url,
			        oneOf: Array [
			          Object {
			            scheme: /\\^data\\$/,
			            type: asset/inline,
			          },
			          Object {
			            type: asset/resource,
			          },
			        ],
			      },
			      Object {
			        dependency: bundle-url,
			        oneOf: Array [
			          Object {
			            scheme: /\\^data\\$/,
			            type: asset/inline,
			          },
			          Object {
			            test: Object {
			              not: /\\\\\\.\\[cm\\]\\?js\\$/,
			            },
			            type: asset/resource,
			          },
			        ],
			      },
			      Object {
			        type: json,
			        with: Object {
			          type: json,
			        },
			      },
			      Object {
			        as: [resource-path].text,
			        type: asset/source,
			        with: Object {
			          type: text,
			        },
			      },
			      Object {
			        as: [resource-path].bytes,
			        type: asset/bytes,
			        with: Object {
			          type: bytes,
			        },
			      },
			    ],
			    generator: Object {
			      css: Object {
			        esModule: true,
			        exportsOnly: false,
			      },
			      css/auto: Object {
			        esModule: true,
			        exportsConvention: as-is,
			        exportsOnly: false,
			        localIdentHashDigest: base64url,
			        localIdentHashDigestLength: 6,
			        localIdentHashFunction: xxhash64,
			        localIdentHashSalt: undefined,
			        localIdentName: [fullhash],
			      },
			      css/global: Object {
			        esModule: true,
			        exportsConvention: as-is,
			        exportsOnly: false,
			        localIdentHashDigest: base64url,
			        localIdentHashDigestLength: 6,
			        localIdentHashFunction: xxhash64,
			        localIdentHashSalt: undefined,
			        localIdentName: [fullhash],
			      },
			      css/module: Object {
			        esModule: true,
			        exportsConvention: as-is,
			        exportsOnly: false,
			        localIdentHashDigest: base64url,
			        localIdentHashDigestLength: 6,
			        localIdentHashFunction: xxhash64,
			        localIdentHashSalt: undefined,
			        localIdentName: [fullhash],
			      },
			      json: Object {
			        JSONParse: true,
			      },
			    },
			    noParse: undefined,
			    parser: Object {
			      asset: Object {
			        dataUrlCondition: Object {
			          maxSize: 8096,
			        },
			      },
			      css: Object {
			        import: true,
			        namedExports: true,
			        url: true,
			      },
			      css/auto: Object {
			        animation: true,
			        container: true,
			        customIdents: true,
			        dashedIdents: true,
			        function: true,
			        grid: true,
			        import: true,
			        namedExports: true,
			        pure: false,
			        url: true,
			      },
			      css/global: Object {
			        animation: true,
			        container: true,
			        customIdents: true,
			        dashedIdents: true,
			        function: true,
			        grid: true,
			        import: true,
			        namedExports: true,
			        url: true,
			      },
			      css/module: Object {
			        animation: true,
			        container: true,
			        customIdents: true,
			        dashedIdents: true,
			        function: true,
			        grid: true,
			        import: true,
			        namedExports: true,
			        pure: false,
			        url: true,
			      },
			      javascript: Object {
			        commonjs: true,
			        createRequire: false,
			        deferImport: false,
			        dynamicImportMode: lazy,
			        dynamicImportPrefetch: false,
			        dynamicImportPreload: false,
			        dynamicUrl: true,
			        exportsPresence: error,
			        exprContextCritical: true,
			        importDynamic: true,
			        importMeta: true,
			        importMetaResolve: false,
			        jsx: false,
			        requireAlias: false,
			        requireAsExpression: true,
			        requireDynamic: true,
			        requireResolve: true,
			        sourceImport: false,
			        strictThisContextOnImports: false,
			        typeReexportsPresence: no-tolerant,
			        unknownContextCritical: true,
			        url: true,
			        urlBundle: false,
			        worker: Array [
			          ...,
			        ],
			        wrappedContextCritical: false,
			        wrappedContextRegExp: /\\.\\*/,
			      },
			      json: Object {
			        exportsDepth: 9007199254740991,
			      },
			    },
			    rules: Array [],
			  },
			  name: undefined,
			  node: Object {
			    __dirname: warn-mock,
			    __filename: warn-mock,
			    global: warn,
			  },
			  optimization: Object {
			    avoidEntryIife: false,
			    chunkIds: natural,
			    concatenateModules: false,
			    emitOnErrors: true,
			    inlineExports: false,
			    innerGraph: false,
			    mangleExports: false,
			    mergeDuplicateChunks: true,
			    minimize: false,
			    minimizer: Array [
			      SwcJsMinimizerRspackPlugin {
			        _args: Array [],
			        affectedHooks: compilation,
			        name: SwcJsMinimizerRspackPlugin,
			      },
			      LightningCssMinimizerRspackPlugin {
			        _args: Array [],
			        affectedHooks: undefined,
			        name: LightningCssMinimizerRspackPlugin,
			      },
			    ],
			    moduleIds: natural,
			    nodeEnv: false,
			    providedExports: true,
			    realContentHash: false,
			    removeEmptyChunks: true,
			    runtimeChunk: false,
			    sideEffects: flag,
			    splitChunks: Object {
			      automaticNameDelimiter: -,
			      cacheGroups: Object {
			        default: Object {
			          idHint: ,
			          minChunks: 2,
			          priority: -20,
			          reuseExistingChunk: true,
			        },
			        defaultVendors: Object {
			          idHint: vendors,
			          priority: -10,
			          reuseExistingChunk: true,
			          test: /\\[\\\\\\\\/\\]node_modules\\[\\\\\\\\/\\]/,
			        },
			      },
			      chunks: async,
			      dedupDepth: 0,
			      defaultSizeTypes: Array [
			        javascript,
			        css,
			        unknown,
			      ],
			      enforceSizeThreshold: 30000,
			      hidePathInfo: false,
			      maxAsyncRequests: Infinity,
			      maxInitialRequests: Infinity,
			      minChunks: 1,
			      minRemainingSize: undefined,
			      minSize: 10000,
			      usedExports: false,
			    },
			    usedExports: false,
			  },
			  output: Object {
			    assetModuleFilename: [hash][ext][query],
			    asyncChunks: true,
			    bundlerInfo: Object {
			      bundler: rspack,
			      force: false,
			      version: $version$,
			    },
			    chunkFilename: [name].js,
			    chunkFormat: array-push,
			    chunkLoadTimeout: 120000,
			    chunkLoading: jsonp,
			    chunkLoadingGlobal: rspackChunk_rspack_tests,
			    clean: false,
			    compareBeforeEmit: true,
			    crossOriginLoading: false,
			    cssChunkFilename: [name].css,
			    cssFilename: [name].css,
			    devtoolFallbackModuleFilenameTemplate: undefined,
			    devtoolModuleFilenameTemplate: undefined,
			    devtoolNamespace: @rspack/tests,
			    enabledChunkLoadingTypes: Array [
			      jsonp,
			      import-scripts,
			    ],
			    enabledLibraryTypes: Array [],
			    enabledWasmLoadingTypes: Array [
			      fetch,
			    ],
			    environment: Object {
			      arrowFunction: true,
			      asyncFunction: true,
			      bigIntLiteral: true,
			      computedProperty: true,
			      const: true,
			      destructuring: true,
			      document: true,
			      dynamicImport: undefined,
			      dynamicImportInWorker: undefined,
			      forOf: true,
			      globalThis: undefined,
			      importMetaDirnameAndFilename: undefined,
			      logicalAssignment: false,
			      methodShorthand: true,
			      module: undefined,
			      nodePrefixForCoreModules: true,
			      optionalChaining: true,
			      spread: true,
			      symbol: true,
			      templateLiteral: true,
			      topLevelAwait: true,
			    },
			    filename: [name].js,
			    globalObject: self,
			    hashDigest: hex,
			    hashDigestLength: 16,
			    hashFunction: xxhash64,
			    hashSalt: undefined,
			    hotUpdateChunkFilename: [id].[fullhash].hot-update.js,
			    hotUpdateGlobal: rspackHotUpdate_rspack_tests,
			    hotUpdateMainFilename: [runtime].[fullhash].hot-update.json,
			    iife: true,
			    importFunctionName: import,
			    importMetaName: import.meta,
			    library: undefined,
			    module: false,
			    path: <TEST_ROOT>/dist,
			    pathinfo: false,
			    publicPath: auto,
			    scriptType: false,
			    sourceMapFilename: [file].map[query],
			    strictModuleErrorHandling: false,
			    trustedTypes: undefined,
			    uniqueName: @rspack/tests,
			    wasmLoading: fetch,
			    wasmStreamingFallback: true,
			    webassemblyModuleFilename: [hash].module.wasm,
			    workerChunkLoading: import-scripts,
			    workerPublicPath: ,
			    workerWasmLoading: fetch,
			  },
			  performance: false,
			  plugins: Array [],
			  resolve: Object {
			    aliasFields: Array [],
			    byDependency: Object {
			      amd: Object {
			        aliasFields: Array [
			          browser,
			        ],
			        conditionNames: Array [
			          require,
			          module,
			          ...,
			        ],
			        extensions: Array [
			          .js,
			          .json,
			        ],
			        mainFields: Array [
			          browser,
			          module,
			          ...,
			        ],
			      },
			      bundle-url: Object {
			        aliasFields: Array [
			          browser,
			        ],
			        conditionNames: Array [
			          import,
			          module,
			          ...,
			        ],
			        extensions: Array [
			          .js,
			          .json,
			        ],
			        mainFields: Array [
			          browser,
			          module,
			          ...,
			        ],
			        preferRelative: true,
			      },
			      commonjs: Object {
			        aliasFields: Array [
			          browser,
			        ],
			        conditionNames: Array [
			          require,
			          module,
			          ...,
			        ],
			        extensions: Array [
			          .js,
			          .json,
			        ],
			        mainFields: Array [
			          browser,
			          module,
			          ...,
			        ],
			      },
			      css-import: Object {
			        conditionNames: Array [
			          production,
			          style,
			        ],
			        extensions: Array [
			          .css,
			        ],
			        mainFields: Array [
			          style,
			          ...,
			        ],
			        mainFiles: Array [],
			        preferRelative: true,
			      },
			      css-import-global-module: Object {
			        conditionNames: Array [
			          production,
			          style,
			        ],
			        extensions: Array [
			          .css,
			        ],
			        mainFields: Array [
			          style,
			          ...,
			        ],
			        mainFiles: Array [],
			        preferRelative: true,
			      },
			      css-import-local-module: Object {
			        conditionNames: Array [
			          production,
			          style,
			        ],
			        extensions: Array [
			          .css,
			        ],
			        mainFields: Array [
			          style,
			          ...,
			        ],
			        mainFiles: Array [],
			        preferRelative: true,
			      },
			      esm: Object {
			        aliasFields: Array [
			          browser,
			        ],
			        conditionNames: Array [
			          import,
			          module,
			          ...,
			        ],
			        extensions: Array [
			          .js,
			          .json,
			        ],
			        mainFields: Array [
			          browser,
			          module,
			          ...,
			        ],
			      },
			      loader: Object {
			        aliasFields: Array [
			          browser,
			        ],
			        conditionNames: Array [
			          require,
			          module,
			          ...,
			        ],
			        extensions: Array [
			          .js,
			          .json,
			        ],
			        mainFields: Array [
			          browser,
			          module,
			          ...,
			        ],
			      },
			      loaderImport: Object {
			        aliasFields: Array [
			          browser,
			        ],
			        conditionNames: Array [
			          import,
			          module,
			          ...,
			        ],
			        extensions: Array [
			          .js,
			          .json,
			        ],
			        mainFields: Array [
			          browser,
			          module,
			          ...,
			        ],
			      },
			      unknown: Object {
			        aliasFields: Array [
			          browser,
			        ],
			        conditionNames: Array [
			          require,
			          module,
			          ...,
			        ],
			        extensions: Array [
			          .js,
			          .json,
			        ],
			        mainFields: Array [
			          browser,
			          module,
			          ...,
			        ],
			      },
			      url: Object {
			        preferRelative: true,
			      },
			      wasm: Object {
			        aliasFields: Array [
			          browser,
			        ],
			        conditionNames: Array [
			          import,
			          module,
			          ...,
			        ],
			        extensions: Array [
			          .js,
			          .json,
			        ],
			        mainFields: Array [
			          browser,
			          module,
			          ...,
			        ],
			      },
			      worker: Object {
			        aliasFields: Array [
			          browser,
			        ],
			        conditionNames: Array [
			          import,
			          module,
			          ...,
			        ],
			        extensions: Array [
			          .js,
			          .json,
			        ],
			        mainFields: Array [
			          browser,
			          module,
			          ...,
			        ],
			        preferRelative: true,
			      },
			    },
			    conditionNames: Array [
			      webpack,
			      production,
			      browser,
			    ],
			    exportsFields: Array [
			      exports,
			    ],
			    extensions: Array [],
			    importsFields: Array [
			      imports,
			    ],
			    mainFields: Array [
			      main,
			    ],
			    mainFiles: Array [
			      index,
			    ],
			    modules: Array [
			      node_modules,
			    ],
			    pnp: false,
			    roots: Array [],
			  },
			  resolveLoader: Object {
			    conditionNames: Array [
			      loader,
			      require,
			      node,
			    ],
			    exportsFields: Array [
			      exports,
			    ],
			    extensions: Array [
			      .js,
			    ],
			    mainFields: Array [
			      loader,
			      main,
			    ],
			    mainFiles: Array [
			      index,
			    ],
			  },
			  snapshot: Object {
			    buildDependencies: Object {
			      hash: true,
			      timestamp: true,
			    },
			    contextModule: Object {
			      timestamp: true,
			    },
			    immutablePaths: Array [],
			    managedPaths: Array [
			      /\\[\\\\\\\\/\\]node_modules\\[\\\\\\\\/\\]\\[\\^\\.\\]/,
			    ],
			    module: Object {
			      timestamp: true,
			    },
			    resolve: Object {
			      timestamp: true,
			    },
			    resolveBuildDependencies: Object {
			      hash: true,
			      timestamp: true,
			    },
			    unmanagedPaths: Array [],
			  },
			  stats: Object {},
			  target: web,
			  watch: false,
			  watchOptions: Object {},
			}
		`)
};
