const CSS_MODULE_REGEX = /\.module(s)?\.\w+$/i;
const CSS_ICSS_REGEX = /\.icss\.\w+$/i;

function isCSSModules(modules, loaderContext) {
  if (!modules) return false;
  if (modules === true || typeof modules === 'string') return true;
  const { auto } = modules;
  if (auto === undefined) return true;
  if (auto === false) return false;
  const resourcePath =
    loaderContext._module?.matchResource || loaderContext.resourcePath;
  if (auto instanceof RegExp) return auto.test(resourcePath);
  if (typeof auto === 'function') {
    return auto(
      resourcePath,
      loaderContext.resourceQuery,
      loaderContext.resourceFragment,
    );
  }
  return (
    CSS_MODULE_REGEX.test(resourcePath) || CSS_ICSS_REGEX.test(resourcePath)
  );
}

export function pitch() {
  const { modules } = this.getOptions();
  if (!isCSSModules(modules, this)) {
    return '';
  }
}

export default function ignoreCssLoader(source) {
  return source.includes('___CSS_LOADER_EXPORT___') ? '' : source;
}
