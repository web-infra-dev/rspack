

let watcher = null;

function close(watcher, callback) {
  return new Promise(res => {
    const onClose = () => {
      callback();
      res();
    };
    watcher.close(onClose);
  });
}
/** @type {import('@rspack/test-tools').TCompilerCaseConfig[]} */
export default [{
  description: "multiple calls watcher: each callback should be called",
  options(context) {
    return {
      mode: "development",
      entry: "./a.js",
      output: {
        filename: "bundle.js"
      }
    };
  },
  async compiler(context, compiler) {

  },
  async build(context, compiler) {
    watcher = compiler.watch({ poll: 300 }, () => { });

  },
  async check() {
    let num = 0;

    await Promise.all([
      close(watcher, () => (num += 1)),
      close(watcher, () => (num += 10))
    ]);
    await Promise.all([
      close(watcher, () => (num += 100)),
      close(watcher, () => (num += 1000))
    ]);

    expect(num).toBe(1111);
  }
}, {
  name: "close-before-initial-build",
  description: "should not start the initial build after closing",
  async build(context, compiler) {
    let builds = 0;
    compiler.hooks.watchRun.tap("WatchClose", () => {
      builds++;
    });
    const watching = compiler.watch({}, () => { });

    await new Promise((resolve, reject) => {
      watching.close(err => (err ? reject(err) : resolve()));
    });
    await new Promise(resolve => setImmediate(resolve));

    expect(builds).toBe(0);
  }
}];
