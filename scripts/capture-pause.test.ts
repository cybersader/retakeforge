import { describe, expect, test } from "bun:test";
import { CapturePauseController } from "../src/lib/capturePause";

function deferred() {
  let resolve!: () => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<void>((ok, fail) => {
    resolve = ok;
    reject = fail;
  });
  return { promise, resolve, reject };
}

describe("CapturePauseController", () => {
  test("repeated explicit pause while pending invokes once", async () => {
    const first = deferred();
    const invokes: boolean[] = [];
    const optimistic: boolean[] = [];
    const controller = new CapturePauseController({
      invoke: (paused) => { invokes.push(paused); return first.promise; },
      onOptimistic: (paused) => optimistic.push(paused),
      onFailure: () => undefined,
    });

    const one = controller.request(true, false);
    const two = controller.request(true, true);
    expect(one).toBe(two);
    expect(invokes).toEqual([true]);
    expect(optimistic).toEqual([true]);
    first.resolve();
    await one;
  });

  test("opposing pending requests serialize and coalesce to the latest state", async () => {
    const first = deferred();
    const second = deferred();
    const invokes: boolean[] = [];
    const controller = new CapturePauseController({
      invoke: (paused) => {
        invokes.push(paused);
        return invokes.length === 1 ? first.promise : second.promise;
      },
      onOptimistic: () => undefined,
      onFailure: () => undefined,
    });

    const operation = controller.request(true, false);
    const sameOperation = controller.request(false, true);
    controller.request(false, true);
    expect(operation).toBe(sameOperation);
    expect(invokes).toEqual([true]);

    first.resolve();
    await Promise.resolve();
    expect(invokes).toEqual([true, false]);
    second.resolve();
    await operation;
  });

  test("failure clears optimistic state and a later request can retry", async () => {
    const invokes: boolean[] = [];
    const optimistic: Array<boolean | undefined> = [];
    let fail = true;
    const controller = new CapturePauseController({
      invoke: async (paused) => {
        invokes.push(paused);
        if (fail) throw new Error("pause failed");
      },
      onOptimistic: (paused) => optimistic.push(paused),
      onFailure: () => optimistic.push(undefined),
    });

    await expect(controller.request(true, false)).rejects.toThrow("pause failed");
    expect(optimistic).toEqual([true, undefined]);
    fail = false;
    await controller.request(true, false);
    expect(invokes).toEqual([true, true]);
  });

  test("already-satisfied explicit operations are idempotent", async () => {
    let invokes = 0;
    const controller = new CapturePauseController({
      invoke: async () => { invokes += 1; },
      onOptimistic: () => undefined,
      onFailure: () => undefined,
    });
    await controller.request(true, true);
    await controller.request(false, false);
    expect(invokes).toBe(0);
  });

  test("waitSettled waits for an in-flight pause request before callers proceed", async () => {
    const first = deferred();
    const order: string[] = [];
    const controller = new CapturePauseController({
      invoke: async () => {
        await first.promise;
        order.push("paused");
      },
      onOptimistic: () => undefined,
      onFailure: () => undefined,
    });

    const req = controller.request(true, false);
    const after = controller.waitSettled().then(() => order.push("undo"));
    await Promise.resolve();
    expect(order).toEqual([]);
    first.resolve();
    await Promise.all([req, after]);
    expect(order).toEqual(["paused", "undo"]);
  });

  test("waitSettled rejects when pause fails so callers can surface the blocked reason", async () => {
    const first = deferred();
    const events: string[] = [];
    const controller = new CapturePauseController({
      invoke: async () => {
        await first.promise;
        throw new Error("pause failed");
      },
      onOptimistic: (p) => events.push(`opt:${p}`),
      onFailure: () => events.push("cleared"),
    });

    const req = controller.request(true, false).catch(() => undefined);
    const after = controller.waitSettled().then(
      () => events.push("undo"),
      () => events.push("blocked"),
    );
    first.resolve();
    await Promise.all([req, after]);
    expect(events).toEqual(["opt:true", "cleared", "blocked"]);
  });
});
