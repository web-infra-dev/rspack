import { isAbsolute } from 'node:path';
import type {
  Configuration,
  ExternalItem,
  ExternalItemObjectKnown,
  ExternalItemUmdValue,
} from '../config';
import { resolveLayerExternals } from './resolveLayerExternals';

const ERROR_PREFIX = 'Invalid Rspack configuration:';

const validateContext = ({ context }: Configuration) => {
  if (context && !isAbsolute(context)) {
    throw new Error(
      `${ERROR_PREFIX} "context" must be an absolute path, get "${context}".`,
    );
  }
};

const devtoolPattern =
  /^(?:eval|(?:(?:inline|hidden|eval)-)?(?:nosources-)?(?:cheap-(?:module-)?)?source-map(?:-debugids)?)$/;

const indexedDevtoolPattern =
  /^(?:hidden-)?(?:nosources-)?index-source-map(?:-debugids)?$/;

const validateDevtool = ({ devtool }: Configuration) => {
  if (!Array.isArray(devtool)) {
    return;
  }

  for (const [index, entry] of devtool.entries()) {
    const type = entry?.type;
    const use = entry?.use;
    if (type !== 'javascript' && type !== 'css' && type !== 'all') {
      throw new Error(
        `${ERROR_PREFIX} "devtool[${index}].type" must be "all", "javascript" or "css".`,
      );
    }
    if (
      use !== false &&
      (typeof use !== 'string' ||
        (!devtoolPattern.test(use) && !indexedDevtoolPattern.test(use)))
    ) {
      throw new Error(
        `${ERROR_PREFIX} "devtool[${index}].use" must be false, "eval" or a valid source map value.`,
      );
    }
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

/**
 * Performs configuration validation that cannot be covered by TypeScript types.
 */
export function validateRspackConfig(config: Configuration) {
  validateContext(config);
  validateDevtool(config);
  validateSplitChunks(config);
  validateExternalUmd(config);
}
