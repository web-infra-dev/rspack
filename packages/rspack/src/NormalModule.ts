import binding from '@rspack/binding';
import * as liteTapable from '@rspack/lite-tapable';
import type { Compilation } from './Compilation';
import type { LoaderContext } from './config';
import { Module } from './Module';
import { getOrCreateCompilationHooks } from './util/compilationHooks';
import { COMPILATION_HOOKS_MAP_SYMBOL } from './util/symbols';

export interface NormalModuleCompilationHooks {
  loader: liteTapable.SyncHook<[LoaderContext, Module]>;
  readResource: liteTapable.HookMap<
    liteTapable.AsyncSeriesBailHook<[LoaderContext], string | Buffer>
  >;
}

export interface NormalModuleLoaderItem {
  loader: string;
  type: string;
  cache: boolean;
  data: any;
  normalExecuted: boolean;
  pitchExecuted: boolean;
  codeFilter?: string | RegExp;
  filterMatched: boolean;
}

function toNormalModuleLoaderItem(
  descriptor: binding.JsLoaderDescriptor,
): NormalModuleLoaderItem {
  return {
    ...descriptor,
    data: null,
    normalExecuted: false,
    pitchExecuted: false,
    filterMatched: false,
  };
}

export class NormalModule extends Module {
  #resource: string | null = null;
  #request: string | null = null;
  #userRequest: string | null = null;
  #rawRequest: string | null = null;
  #resourceResolveData: Readonly<binding.JsResourceData> | undefined | null =
    null;
  #loaders: NormalModuleLoaderItem[] | null = null;

  static readonly #properties: PropertyDescriptorMap = {
    resource: {
      enumerable: true,
      configurable: true,
      get(this: NormalModule): string {
        if (this.#resource === null) {
          this.#resource = binding.normalModuleGetResource(this);
        }
        return this.#resource;
      },
      set(this: NormalModule, value: string) {
        this.#resource = value;
      },
    },
    request: {
      enumerable: true,
      configurable: true,
      get(this: NormalModule): string {
        if (this.#request === null) {
          this.#request = binding.normalModuleGetRequest(this);
        }
        return this.#request;
      },
      set(this: NormalModule, value: string) {
        this.#request = value;
      },
    },
    userRequest: {
      enumerable: true,
      configurable: true,
      get(this: NormalModule): string {
        if (this.#userRequest === null) {
          this.#userRequest = binding.normalModuleGetUserRequest(this);
        }
        return this.#userRequest;
      },
      set(this: NormalModule, value: string) {
        this.#userRequest = value;
      },
    },
    rawRequest: {
      enumerable: true,
      configurable: true,
      get(this: NormalModule): string {
        if (this.#rawRequest === null) {
          this.#rawRequest = binding.normalModuleGetRawRequest(this);
        }
        return this.#rawRequest;
      },
      set(this: NormalModule, value: string) {
        this.#rawRequest = value;
      },
    },
    resourceResolveData: {
      enumerable: true,
      configurable: true,
      get(this: NormalModule): Readonly<binding.JsResourceData> | undefined {
        if (this.#resourceResolveData === null) {
          this.#resourceResolveData =
            binding.normalModuleGetResourceResolveData(this);
        }
        return this.#resourceResolveData;
      },
      set(
        this: NormalModule,
        value: Readonly<binding.JsResourceData> | undefined,
      ) {
        this.#resourceResolveData = value;
      },
    },
    loaders: {
      enumerable: true,
      configurable: true,
      get(this: NormalModule): NormalModuleLoaderItem[] {
        if (this.#loaders === null) {
          this.#loaders = binding
            .normalModuleGetLoaders(this)
            .map(toNormalModuleLoaderItem);
        }
        return this.#loaders;
      },
      set(this: NormalModule, value: NormalModuleLoaderItem[]) {
        this.#loaders = value;
      },
    },
    matchResource: {
      enumerable: true,
      configurable: true,
      get(this: NormalModule): string | undefined {
        return binding.normalModuleGetMatchResource(this);
      },
      set(this: NormalModule, value: string | undefined) {
        binding.normalModuleSetMatchResource(this, value);
      },
    },
    error: {
      enumerable: true,
      configurable: true,
      get(this: NormalModule): binding.RspackError | undefined {
        return binding.normalModuleGetError(this);
      },
    },
  };

  declare readonly resource: string;
  declare readonly request: string;
  declare readonly userRequest: string;
  declare readonly rawRequest: string;
  declare readonly resourceResolveData:
    Readonly<binding.JsResourceData> | undefined;
  declare readonly loaders: NormalModuleLoaderItem[];
  declare matchResource: string | undefined;
  declare readonly error: binding.RspackError | undefined;

  constructor() {
    super();
    const properties = NormalModule.#properties;
    Object.defineProperty(this, 'resource', properties.resource);
    Object.defineProperty(this, 'request', properties.request);
    Object.defineProperty(this, 'userRequest', properties.userRequest);
    Object.defineProperty(this, 'rawRequest', properties.rawRequest);
    Object.defineProperty(
      this,
      'resourceResolveData',
      properties.resourceResolveData,
    );
    Object.defineProperty(this, 'loaders', properties.loaders);
    Object.defineProperty(this, 'matchResource', properties.matchResource);
    Object.defineProperty(this, 'error', properties.error);
  }

  static getCompilationHooks(
    compilation: Compilation,
  ): NormalModuleCompilationHooks {
    if (!(COMPILATION_HOOKS_MAP_SYMBOL in compilation)) {
      throw new TypeError(
        "The 'compilation' argument must be an instance of Compilation",
      );
    }

    return getOrCreateCompilationHooks(compilation, compilation, () => ({
      loader: new liteTapable.SyncHook(['loaderContext', 'module']),
      readResource: new liteTapable.HookMap(
        () => new liteTapable.AsyncSeriesBailHook(['loaderContext']),
      ),
    }));
  }
}
