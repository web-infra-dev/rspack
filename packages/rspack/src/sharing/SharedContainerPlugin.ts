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
        const getFilename = (): string | undefined => {
          const chunk = compilation.namedChunks.get(shareName);
          assert(chunk, `Can not get shared ${shareName} chunk!`);

          const files = Array.from(chunk.files).filter(
            (file) =>
              !file.includes(HOT_UPDATE_SUFFIX) && !file.endsWith('.css'),
          );
          assert(
            files.length <= 1,
            `shared ${shareName} chunk should not have multiple files!, current files: ${files.join(
              ',',
            )}`,
          );
          return files[0];
        };

        // Keep the original name in case compression removes the asset before hashing.
        compilation.hooks.processAssets.tap('getShareContainerFile', () => {
          assert(
            compilation.entrypoints.has(shareName),
            `Can not get shared ${shareName} entryPoint!`,
          );
          const filename = getFilename();
          assert(filename, `no files found for shared ${shareName} chunk`);
          this.filename = filename;
        });

        compilation.hooks.processAssets.tap(
          {
            name: 'updateShareContainerFile',
            // Pick up the real content hash before transfer plugins run.
            stage:
              compiler.rspack.Compilation.PROCESS_ASSETS_STAGE_OPTIMIZE_HASH +
              1,
          },
          () => {
            this.filename = getFilename() ?? this.filename;
          },
        );
      },
    );
  }
}
