globalThis.order.push('before');
globalThis.done = Promise.all([
  import('./dynamic-dep.js'),
  import('./dynamic-dep.js'),
]).then(([first, second]) => {
  globalThis.result = [first.value, second.value];
  globalThis.order.push('then');
});
globalThis.order.push('after');
