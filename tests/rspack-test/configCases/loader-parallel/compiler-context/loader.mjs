/** @type {import('@rspack/core').LoaderDefinition} */
export default function () {
  const compiler = this._compiler;
  return `module.exports = ${JSON.stringify({
    webpackVersion: compiler.webpack.version,
    webpackRspackVersion: compiler.webpack.rspackVersion,
    rspackVersion: compiler.rspack.version,
    rspackRspackVersion: compiler.rspack.rspackVersion,
    experimentsCss: compiler.options.experiments.css ?? null,
  })}`;
}
