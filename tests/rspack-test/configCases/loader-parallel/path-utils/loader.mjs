import path from 'node:path';

export default function () {
  const { absolutify, contextify } = this.utils;
  const contexts = [this.context, path.join(this.context, 'nested')];

  return `module.exports = ${JSON.stringify({
    parallel: this.parallel,
    relative: contexts.map(context => contextify(context, this.resourcePath)),
    absolute: contexts.map(context => absolutify(context, './resource.js')),
    context: this.context,
  })}`;
}
