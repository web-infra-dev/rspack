import { describe, expect, it } from 'rstack/test';
import type { Compiler } from '../../src/Compiler';
import type { LoaderContext } from '../../src/config/adapterRuleUse';
import { createParallelV1Handlers } from '../../src/loader-runner/parallel-v1/handlers';
import { RequestType } from '../../src/loader-runner/parallel-v1/protocol';
import { serializeError } from '../../src/util/worker/error';

describe('createParallelV1Handlers', () => {
  it('preserves undefined stack for string warnings and errors', () => {
    const warnings: Error[] = [];
    const errors: Error[] = [];
    const { handleIncomingRequest } = createParallelV1Handlers(
      {} as Compiler,
      {
        emitWarning(warning: Error) {
          warnings.push(warning);
        },
        emitError(error: Error) {
          errors.push(error);
        },
      } as unknown as LoaderContext,
    );

    handleIncomingRequest(
      RequestType.EmitWarning,
      serializeError('plain warning'),
    );
    handleIncomingRequest(RequestType.EmitError, serializeError('plain error'));

    const withStack = new Error('boom');
    withStack.stack = 'Error: boom\n    at loader.js:1:1';
    handleIncomingRequest(RequestType.EmitError, serializeError(withStack));

    expect(warnings).toHaveLength(1);
    expect(warnings[0].message).toBe('plain warning');
    expect(warnings[0].stack).toBeUndefined();

    expect(errors).toHaveLength(2);
    expect(errors[0].message).toBe('plain error');
    expect(errors[0].stack).toBeUndefined();
    expect(errors[1].message).toBe('boom');
    expect(errors[1].stack).toBe('Error: boom\n    at loader.js:1:1');
  });
});
