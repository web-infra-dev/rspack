import {
  type BuiltinPlugin,
  BuiltinPluginName,
  type RawSharedContainerPluginOptions,
} from '@rspack/binding';
import {
  createBuiltinPlugin,
  RspackBuiltinPlugin,
} from '../builtin-plugin/base';
import type { Compilation } from '../Compilation';
import type { Compiler } from '../Compiler';
import type { LibraryOptions } from '../config';
import type { ShareScope } from './SharePlugin';
import { encodeName } from './utils';

export type SharedContainerPluginOptions = {
  mfName: string;
  shareName: string;
  version: string;
  request: string;
  shareKey?: string;
  shareScope?: ShareScope;
  layer?: string;
  library?: LibraryOptions;
  independentShareFileName?: string;
  artifactIdentity?: string;
};

function assert(condition: any, msg: string): asserts condition {
  if (!condition) {
    throw new Error(msg);
  }
}

const HOT_UPDATE_SUFFIX = '.hot-update';

export class SharedContainerPlugin extends RspackBuiltinPlugin {
  name = BuiltinPluginName.SharedContainerPlugin;
  filename = '';
  _options: RawSharedContainerPluginOptions;
  _shareName: string;
  _globalName: string;

  constructor(options: SharedContainerPluginOptions) {
    super();
    const {
      shareName,
      library,
      request,
      independentShareFileName,
      artifactIdentity,
      mfName,
    } = options;
    const version = options.version || '0.0.0';
    this._globalName = encodeName(
      mfName,
      shareName,
      version,
      ...(artifactIdentity ? [artifactIdentity] : []),
    );
    const fileName = independentShareFileName || `${version}/share-entry.js`;
    this._shareName = shareName;
    this._options = {
      name: shareName,
      request: request,
      shareKey: options.shareKey ?? shareName,
      shareScope: options.shareScope ?? 'default',
      layer: options.layer,
      library: (library
        ? { ...library, name: this._globalName }
        : undefined) || {
        type: 'global',
        name: this._globalName,
      },
      version,
      fileName,
    };
  }
  getData(): [string, string, string] {
    return [
      // Placeholders such as `[contenthash]` are only resolved in the emitted filename.
      this.filename || this._options.fileName!,
      this._globalName,
      this._options.version,
    ];
  }

  raw(compiler: Compiler): BuiltinPlugin {
    const { library } = this._options;
    if (!compiler.options.output.enabledLibraryTypes!.includes(library.type)) {
      compiler.options.output.enabledLibraryTypes!.push(library.type);
    }
    return createBuiltinPlugin(this.name, this._options);
  }

  apply(compiler: Compiler) {
    super.apply(compiler);
    const shareName = this._shareName;
    compiler.hooks.thisCompilation.tap(
      this.name,
      (compilation: Compilation) => {
        compilation.hooks.processAssets.tap(
          {
            name: 'getShareContainerFile',
            // Run after the real content hash renamed the file, and before plugins such as
            // `compression-webpack-plugin` can delete it in `PROCESS_ASSETS_STAGE_OPTIMIZE_TRANSFER`.
            stage:
              compiler.rspack.Compilation.PROCESS_ASSETS_STAGE_OPTIMIZE_HASH +
              1,
          },
          () => {
            const remoteEntryPoint = compilation.entrypoints.get(shareName);
            assert(
              remoteEntryPoint,
              `Can not get shared ${shareName} entryPoint!`,
            );
            const remoteEntryNameChunk = compilation.namedChunks.get(shareName);
            assert(
              remoteEntryNameChunk,
              `Can not get shared ${shareName} chunk!`,
            );

            const files = Array.from(
              remoteEntryNameChunk.files as Iterable<string>,
            ).filter(
              (f: string) =>
                !f.includes(HOT_UPDATE_SUFFIX) && !f.endsWith('.css'),
            );
            assert(
              files.length > 0,
              `no files found for shared ${shareName} chunk`,
            );
            assert(
              files.length === 1,
              `shared ${shareName} chunk should not have multiple files!, current files: ${files.join(
                ',',
              )}`,
            );
            this.filename = files[0];
          },
        );
      },
    );
  }
}
