import { createRequire } from 'node:module';
import path from 'node:path';
import { parentPort } from 'node:worker_threads';
import {
  callExport,
  encodeError,
  type JobMessage,
  type ResponseMessage,
} from './protocol';

const require = createRequire(import.meta.url);
const port = parentPort!;

const context = Object.freeze({
  get webpack() {
    return require(path.resolve(import.meta.dirname, 'index.js'));
  },
});

port.on('message', async ([id, module, method, args]: JobMessage) => {
  try {
    const value = await callExport(
      require(module),
      module,
      method,
      args,
      context,
    );
    port.postMessage([id, true, value] satisfies ResponseMessage);
  } catch (error) {
    port.postMessage([id, false, encodeError(error)] satisfies ResponseMessage);
  }
});
