import { afterEach, describe, expect, test } from "bun:test";
import { createRoot } from "solid-js";
import { createSharedStreamStatsPoller, LOST_ANSWER_MS, type StreamStats } from "../src/lib/useStreamStats";
import {
  cachedThumb,
  clearThumbCache,
  MAX_CACHED_THUMBS,
  requestThumb,
  thumbCacheSize,
} from "../src/lib/thumbScheduler";

const sampleStats = (gops: number): StreamStats => ({
  gop_count: Math.min(gops, 30),
  gops_completed: gops,
  is_streaming: true,
  is_paused: false,
  bitrate_kbps: 7000,
  streaming_duration_ms: gops * 1000,
});

describe("shared stream stats poller", () => {
  test("one answer that never comes does not stop the page, and a late one is not believed", async () => {
    let now = 0;
    let tick = () => {};
    const waiting: ((s: StreamStats) => void)[] = [];
    const settle = async () => { for (let i = 0; i < 4; i++) await Promise.resolve(); };
    await createRoot(async (dispose) => {
      const poller = createSharedStreamStatsPoller({
        fetchStats: () => new Promise<StreamStats>((done) => { waiting.push(done); }),
        setInterval: (fn) => { tick = fn; return 1 as unknown as ReturnType<typeof setInterval>; },
        clearInterval: () => {},
        now: () => now,
      });
      const stop = poller.subscribe(300);
      now = LOST_ANSWER_MS - 1;
      tick();
      expect(waiting.length).toBe(1);
      now = LOST_ANSWER_MS;
      tick();
      expect(waiting.length).toBe(2);
      waiting[1](sampleStats(9));
      await settle();
      expect(poller.stats().gops_completed).toBe(9);
      waiting[0](sampleStats(3));
      await settle();
      expect(poller.stats().gops_completed).toBe(9);
      stop();
      dispose();
    });
  });

  test("six subscribers share one timer at the shortest interval and skip overlapping polls", async () => {
    const activeTimers = new Map<number, { fn: () => void; ms: number }>();
    let timerSeq = 1;
    let calls = 0;
    let pending: ((s: StreamStats) => void) | undefined;

    await createRoot(async (dispose) => {
      try {
        const poller = createSharedStreamStatsPoller({
          fetchStats: () => {
            calls++;
            return new Promise<StreamStats>((resolve) => {
              pending = resolve;
            });
          },
          setInterval: (fn, ms) => {
            const id = timerSeq++;
            activeTimers.set(id, { fn, ms });
            return id as unknown as ReturnType<typeof setInterval>;
          },
          clearInterval: (id) => {
            activeTimers.delete(id as unknown as number);
          },
        });

        const unsubs = [300, 300, 300, 1000, 1000, 1500].map((ms) => poller.subscribe(ms));
        expect(activeTimers.size).toBe(1);
        expect([...activeTimers.values()][0].ms).toBe(300);
        expect(calls).toBe(1);

        // A tick while the first invoke is still in flight does not stack another invoke.
        [...activeTimers.values()][0].fn();
        expect(calls).toBe(1);

        pending!(sampleStats(5));
        await Promise.resolve();
        await Promise.resolve();
        expect(poller.stats().gops_completed).toBe(5);

        // Next tick fires one shared invoke, not six.
        [...activeTimers.values()][0].fn();
        expect(calls).toBe(2);
        pending!(sampleStats(6));
        await Promise.resolve();
        await Promise.resolve();
        expect(poller.stats().gops_completed).toBe(6);

        // Removing all 300 ms subscribers slows the single timer to 1000 ms.
        unsubs[0]();
        unsubs[1]();
        unsubs[2]();
        expect(activeTimers.size).toBe(1);
        expect([...activeTimers.values()][0].ms).toBe(1000);

        // Removing the rest stops polling completely.
        unsubs[3]();
        unsubs[4]();
        unsubs[5]();
        expect(activeTimers.size).toBe(0);
      } finally {
        dispose();
      }
    });
  });

  test("throttles repeated failures and reports recovery once", async () => {
    const activeTimers = new Map<number, { fn: () => void; ms: number }>();
    let timerSeq = 1;
    let shouldFail = true;
    const failures: string[] = [];
    const recoveries: number[] = [];

    await createRoot(async (dispose) => {
      try {
        const poller = createSharedStreamStatsPoller({
          fetchStats: async () => {
            if (shouldFail) throw new Error("backend busy");
            return sampleStats(1);
          },
          setInterval: (fn, ms) => {
            const id = timerSeq++;
            activeTimers.set(id, { fn, ms });
            return id as unknown as ReturnType<typeof setInterval>;
          },
          clearInterval: (id) => {
            activeTimers.delete(id as unknown as number);
          },
          onFailure: (reason) => failures.push(reason),
          onRecovered: (repeats) => recoveries.push(repeats),
        });

        const unsub = poller.subscribe(300);
        await Promise.resolve();
        await Promise.resolve();
        [...activeTimers.values()][0].fn();
        await Promise.resolve();
        await Promise.resolve();
        expect(failures.length).toBe(1);

        shouldFail = false;
        [...activeTimers.values()][0].fn();
        await Promise.resolve();
        await Promise.resolve();
        expect(recoveries).toEqual([1]);
        unsub();
      } finally {
        dispose();
      }
    });
  });
});

describe("thumbScheduler bounded LRU cache", () => {
  afterEach(() => {
    clearThumbCache();
  });

  test("evicts least-recently-used thumbnails and revokes evicted blob URLs", async () => {
    const revoked: string[] = [];
    const origRevoke = URL.revokeObjectURL;
    URL.revokeObjectURL = (url: string) => {
      revoked.push(url);
    };
    try {
      const total = MAX_CACHED_THUMBS + 10;
      for (let seq = 0; seq < MAX_CACHED_THUMBS; seq++) {
        await requestThumb(seq, async (n) => `blob:thumb-${n}`);
      }
      expect(thumbCacheSize()).toBe(MAX_CACHED_THUMBS);
      // Touch seq 0 so seq 1 becomes the oldest entry.
      expect(cachedThumb(0)).toBe("blob:thumb-0");

      for (let seq = MAX_CACHED_THUMBS; seq < total; seq++) {
        await requestThumb(seq, async (n) => `blob:thumb-${n}`);
      }
      expect(thumbCacheSize()).toBe(MAX_CACHED_THUMBS);
      expect(cachedThumb(0)).toBe("blob:thumb-0");
      expect(cachedThumb(1)).toBeUndefined();
      expect(revoked).toContain("blob:thumb-1");
      expect(revoked).not.toContain("blob:thumb-0");
      expect(revoked.length).toBe(10);
    } finally {
      URL.revokeObjectURL = origRevoke;
    }
  });
});
