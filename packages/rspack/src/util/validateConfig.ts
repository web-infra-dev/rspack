import { isAbsolute } from 'node:path';
import type {
  Configuration,
  ExternalItem,
  ExternalItemObjectKnown,
  ExternalItemUmdValue,
} from '../config';
import { resolveLayerExternals } from './resolveLayerExternals';

const ERROR_PREFIX = 'Invalid Rspack configuration:';
const INVALID_PORTABLE_ROOT_NAME_RE = /[\0/\\<>]/;

/**
 * Validates a named root key in `cache.portable.roots`.
 */
export function assertValidPortableRootName(name: string) {
  if (name.length === 0 || INVALID_PORTABLE_ROOT_NAME_RE.test(name)) {
    throw new Error(
      `${ERROR_PREFIX} "cache.portable.roots" root name ${JSON.stringify(name)} must be non-empty and cannot contain NUL bytes, "/", "\\", "<", or ">".`,
    );
  }
}

const validateContext = ({ context }: Configuration) => {
  if (context && !isAbsolute(context)) {
    throw new Error(
      `${ERROR_PREFIX} "context" must be an absolute path, get "${context}".`,
    );
  }
};

const validateSplitChunks = ({ optimization }: Configuration) => {
  if (optimization?.splitChunks) {
    const { minChunks } = optimization.splitChunks;
    if (minChunks !== undefined && minChunks < 1) {
      throw new Error(
        `${ERROR_PREFIX} "optimization.splitChunks.minChunks" must be greater than or equal to 1, get \`${minChunks}\`.`,
      );
    }
  }
};

const validateExternalUmd = ({
  output,
  externals,
  externalsType,
}: Configuration) => {
  let isLibraryUmd = false;
  const library = output?.library;

  if (typeof library === 'object' && library !== null && 'type' in library) {
    isLibraryUmd = library.type === 'umd';
  } else {
    isLibraryUmd = false;
  }

  if (
    !isLibraryUmd ||
    (externalsType !== undefined && externalsType !== 'umd')
  ) {
    return;
  }

  const checkExternalItem = (externalItem: ExternalItem | undefined) => {
    if (typeof externalItem === 'object' && externalItem !== null) {
      const { byLayer } = externalItem as ExternalItemObjectKnown;
      if (typeof byLayer === 'function') return;
      if (byLayer && typeof byLayer === 'object') {
        for (const layer of ['default', ...Object.keys(byLayer)]) {
          checkExternalItem(resolveLayerExternals(externalItem, layer));
        }
        return;
      }
      for (const [request, value] of Object.entries(externalItem)) {
        if (request !== 'byLayer') checkExternalItemValue(value);
      }
    }
  };

  const checkExternalItemValue = (value: ExternalItemUmdValue | undefined) => {
    if (!value || typeof value !== 'object' || Array.isArray(value)) {
      return;
    }

    const requiredKeys = ['root', 'commonjs', 'commonjs2', 'amd'] as const;
    if (requiredKeys.some((key) => value[key] === undefined)) {
      throw new Error(
        `${ERROR_PREFIX} External object must have "root", "commonjs", "commonjs2", "amd" properties when "libraryType" or "externalsType" is "umd", get: ${JSON.stringify(
          value,
          null,
          2,
        )}.`,
      );
    }
  };

  if (!Array.isArray(externals)) {
    checkExternalItem(externals);
  } else {
    externals.forEach((external) => checkExternalItem(external));
  }
};

const validatePortableCache = ({ cache }: Configuration) => {
  if (
    typeof cache === 'object' &&
    cache !== null &&
    cache.type === 'persistent' &&
    typeof cache.portable === 'object' &&
    cache.portable !== null &&
    cache.portable.roots
  ) {
    for (const name of Object.keys(cache.portable.roots)) {
      assertValidPortableRootName(name);
    }
  }
};

/**
 * Performs configuration validation that cannot be covered by TypeScript types.
 */
export function validateRspackConfig(config: Configuration) {
  validateContext(config);
  validateSplitChunks(config);
  validateExternalUmd(config);
  validatePortableCache(config);
}
