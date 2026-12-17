globalThis.order.push('before');
globalThis.done = Promise.all([
  import('./dynamic-dep.js'),
  import('./dynamic-dep.js'),
]);
globalThis.order.push('after');
