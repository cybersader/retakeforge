interface ImportMeta {
  readonly dir: string;
  readonly main: boolean;
  readonly path: string;
  // Matches Vite's ImportMetaEnv index signature without requiring vite/client types
  readonly env: Record<string, any>;
}

declare namespace Bun {
  function file(path: string | URL): {
    text(): Promise<string>;
    json(): Promise<unknown>;
    arrayBuffer(): Promise<ArrayBuffer>;
    exists(): Promise<boolean>;
    readonly size: number;
  };
  function sleep(ms: number): Promise<void>;
  function which(bin: string): string | null;
  function spawnSync(options: {
    cmd: string[];
    cwd?: string;
    env?: Record<string, string | undefined>;
    stdout?: "pipe" | "inherit" | "ignore";
    stderr?: "pipe" | "inherit" | "ignore";
    stdin?: "pipe" | "inherit" | "ignore" | Uint8Array | Blob;
  }): {
    exitCode: number;
    stdout: Uint8Array;
    stderr: Uint8Array;
    success: boolean;
  };
  function serve(options: Record<string, unknown>): {
    readonly port: number;
    readonly url: URL;
    stop(closeActiveConnections?: boolean): Promise<void> | void;
  };
  const CryptoHasher: new (algorithm: string, key?: string | Uint8Array) => {
    update(data: string | Uint8Array | ArrayBuffer): unknown;
    digest(encoding?: "hex" | "base64"): string;
  };
}

declare module "bun:test" {
  export interface Matchers<T = unknown> {
    readonly not: Matchers<T>;
    readonly resolves: Matchers<Awaited<T>>;
    readonly rejects: Matchers<unknown>;
    toBe(expected: unknown): void;
    toEqual(expected: unknown): void;
    toStrictEqual(expected: unknown): void;
    toMatchObject(expected: Record<string, unknown> | readonly unknown[]): void;
    toContain(item: unknown): void;
    toContainEqual(item: unknown): void;
    toMatch(pattern: string | RegExp): void;
    toStartWith(prefix: string): void;
    toEndWith(suffix: string): void;
    toHaveLength(length: number): void;
    toHaveProperty(path: string | readonly string[], value?: unknown): void;
    toBeTrue(): void;
    toBeFalse(): void;
    toBeTruthy(): void;
    toBeFalsy(): void;
    toBeDefined(): void;
    toBeUndefined(): void;
    toBeNull(): void;
    toBeNaN(): void;
    toBeGreaterThan(n: number | bigint): void;
    toBeGreaterThanOrEqual(n: number | bigint): void;
    toBeLessThan(n: number | bigint): void;
    toBeLessThanOrEqual(n: number | bigint): void;
    toBeCloseTo(n: number, precision?: number): void;
    toBeInstanceOf(ctor: abstract new (...args: never[]) => unknown): void;
    toThrow(expected?: string | RegExp | Error | (abstract new (...args: never[]) => unknown)): void;
    toHaveBeenCalled(): void;
    toHaveBeenCalledTimes(count: number): void;
    toHaveBeenCalledWith(...args: unknown[]): void;
    toHaveBeenLastCalledWith(...args: unknown[]): void;
  }

  export interface ExpectStatic {
    <T>(actual: T, message?: string): Matchers<T>;
    any(ctor: unknown): unknown;
    anything(): unknown;
    arrayContaining(arr: readonly unknown[]): unknown;
    objectContaining(obj: Record<string, unknown>): unknown;
    stringContaining(str: string): unknown;
    stringMatching(pattern: string | RegExp): unknown;
  }

  export interface Mock<T extends (...args: never[]) => unknown = (...args: unknown[]) => unknown> {
    (...args: Parameters<T>): ReturnType<T>;
    mock: {
      calls: unknown[][];
      results: { type: string; value: unknown }[];
    };
    mockClear(): this;
    mockReset(): this;
    mockRestore(): void;
    mockImplementation(fn: T): this;
    mockReturnValue(value: ReturnType<T>): this;
  }

  export const jest: {
    useFakeTimers(opts?: Record<string, unknown>): void;
    useRealTimers(): void;
    advanceTimersByTime(ms: number): void;
    clearAllTimers(): void;
    setSystemTime(date?: Date | number): void;
    restoreAllMocks(): void;
    clearAllMocks(): void;
  };

  export interface TestFn {
    (name: string, fn: () => void | Promise<void>, timeout?: number): void;
    each<T extends readonly unknown[]>(
      cases: readonly T[],
    ): (name: string, fn: (...args: T) => void | Promise<void>, timeout?: number) => void;
    skipIf(condition: boolean): TestFn;
    only: TestFn;
    skip: TestFn;
  }

  export const expect: ExpectStatic;
  export function describe(name: string, fn: () => void | Promise<void>): void;
  export const test: TestFn;
  export const it: TestFn;
  export function beforeAll(fn: () => void | Promise<void>): void;
  export function afterAll(fn: () => void | Promise<void>): void;
  export function beforeEach(fn: () => void | Promise<void>): void;
  export function afterEach(fn: () => void | Promise<void>): void;
  export function mock<T extends (...args: never[]) => unknown>(fn?: T): Mock<T>;
  export function spyOn<T extends object, K extends keyof T>(
    obj: T,
    method: K,
  ): Mock<T[K] extends (...args: never[]) => unknown ? T[K] : (...args: unknown[]) => unknown>;
}
