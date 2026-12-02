import { BroadcastChannel } from 'node:worker_threads';

function captureError(fn) {
  try {
    fn();
    return 'did not throw';
  } catch (error) {
    return error instanceof Error ? error.message : String(error);
  }
}

export default function () {
  const { channelName } = this.getOptions();
  const leakedModule = this._module;
  const leakedBuildInfo = leakedModule.buildInfo;
  this.emitFile('emitted.txt', 'hello');
  const leakedAssets = leakedBuildInfo.assets;

  setImmediate(() => {
    const channel = new BroadcastChannel(channelName);
    const fileDepsResult =
      leakedBuildInfo[Symbol.for('rspack.buildInfo.fileDependencies')];
    channel.postMessage({
      type: captureError(() => leakedModule.type),
      identifier: captureError(() => leakedModule.identifier()),
      matchResource: captureError(() => {
        leakedModule.matchResource = 'revoked.js';
      }),
      buildInfo:
        fileDepsResult instanceof Error
          ? fileDepsResult.message
          : String(fileDepsResult),
      assets: captureError(() => Object.keys(leakedAssets)),
    });
    channel.close();
  });

  return `module.exports = ${this.parallel};`;
}
