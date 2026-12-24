import { BroadcastChannel, isMainThread, threadId } from 'node:worker_threads';

/** @type {import('@rspack/core').LoaderDefinition<{ barrierChannel?: string }>} */
export default function () {
  this.cacheable(false);
  const { barrierChannel } = this.getOptions();

  const finish = () => {
    const path = this._compilation.getPath('[name].js', {
      chunk: { name: 'main' },
    });
    this.experiments.emitDiagnostic({
      severity: 'warning',
      message: 'parallel loader exit check',
    });
    this.getLogger('parallel-loader-exit').info('worker log');
    const suffix = this.resourceQuery ? `-${this.resourceQuery.slice(1)}` : '';
    this.emitFile(
      `result${suffix}.json`,
      JSON.stringify({ isMainThread, threadId, path }),
    );
    return 'export default "ok";\n';
  };

  if (!barrierChannel) {
    return finish();
  }

  const callback = this.async();
  const barrier = new BroadcastChannel(barrierChannel);
  let settled = false;
  const timer = setTimeout(() => {
    if (settled) {
      return;
    }
    settled = true;
    barrier.close();
    callback(new Error('Timed out waiting for two distinct loader workers'));
  }, 10_000);
  barrier.onmessage = ({ data }) => {
    if (settled || data?.type !== 'release') {
      return;
    }
    settled = true;
    clearTimeout(timer);
    barrier.close();
    try {
      callback(null, finish());
    } catch (error) {
      callback(error);
    }
  };
  barrier.postMessage({ type: 'arrive', threadId });
}
