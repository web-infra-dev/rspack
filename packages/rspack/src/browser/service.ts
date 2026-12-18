export function setMaxWorkers(
  _value: number | undefined,
  _deprecated?: boolean,
): void {}

export function getMaxWorkers(): number | undefined {
  return undefined;
}

export function getWorkerPoolId(): string {
  return '';
}

export function ensureWorkerPool(): Promise<never> {
  return Promise.reject(new Error('Not support browser'));
}

export function registerParallelLoader(): void {}

export function run(): Promise<never> {
  return Promise.reject(new Error('Not support browser'));
}
