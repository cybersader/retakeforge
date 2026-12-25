const MOST = 24, FORGET_MS = 10_000;

/** Small copies of the thumbnails on the Save strip. They outlive one Look-Back, so coming back to Live
 * does not load them all again. They go when their video rolls off or playback stays away. */
export function createFilmPictures() {
  const copies = new Map<number, HTMLCanvasElement>();
  let axis = "", forget: ReturnType<typeof setTimeout> | undefined;
  return {
    /** Times only mean the same thing within one recording. */
    use(next: string) {
      if (next !== axis) { copies.clear(); axis = next; }
    },
    keep(ms: number, image: ImageBitmap) {
      if (copies.has(ms)) return;
      const copy = document.createElement("canvas");
      copy.width = image.width; copy.height = image.height;
      copy.getContext("2d")?.drawImage(image, 0, 0);
      copies.set(ms, copy);
      if (copies.size > MOST) copies.delete(copies.keys().next().value!);
    },
    at: (ms: number) => copies.get(ms),
    dropBefore(ms: number) { for (const at of copies.keys()) if (at < ms) copies.delete(at); },
    back() { clearTimeout(forget); },
    away() { clearTimeout(forget); forget = setTimeout(() => copies.clear(), FORGET_MS); },
  };
}
