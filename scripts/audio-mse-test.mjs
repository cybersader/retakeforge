#!/usr/bin/env bun
// audio-mse-test.mjs — validate the AUDIO fMP4 design end-to-end WITHOUT the GUI (#102).
//
// 1. ffmpeg synthesizes real AAC (sine, ADTS).
// 2. A byte-exact JS MIRROR of src-tauri/src/stitcher/fmp4.rs's audio path builds the
//    init + fragments (KEEP IN SYNC — the Rust implementation itself is validated by the
//    `audio_fmp4_decodes_with_ffmpeg` cargo test on CI).
// 3. ffprobe must see a valid AAC stream and ffmpeg must decode it with zero errors.
// 4. Headless Chromium (requires AAC support) PLAYS it through a real
//    MediaSource audio SourceBuffer and we assert the clock advances.
//
// Usage: bun scripts/audio-mse-test.mjs   (needs ffmpeg/ffprobe + AAC-capable Chromium)
import { spawnSync } from "node:child_process";
import { standalone } from "./lib/browser.mjs";

if (import.meta.main) await standalone(audioMse, ["--autoplay-policy=no-user-gesture-required"]);

// All diagnostics at -v error are failures, even if FFmpeg exits successfully.
// Pipe the small synthetic sample so failure cannot leave temporary media behind.
function mediaCommand(tool, args, input) {
  const { status, signal, error, stdout, stderr } = spawnSync(tool, ["-v", "error", ...args], {
    input, timeout: 15_000, killSignal: "SIGKILL",
  });
  const diagnostics = stderr?.toString().trim();
  if (error || status !== 0 || diagnostics) {
    throw new Error(`${tool} ${args.join(" ")} failed (${error ?? signal ?? status}): ${diagnostics || "no stderr"}`);
  }
  return stdout;
}

function makeAudio() {
  const data = mediaCommand("ffmpeg", ["-f", "lavfi", "-i", "sine=frequency=440:duration=3", "-c:a", "aac", "-b:a", "96k", "-f", "adts", "pipe:1"]);
  const frames = [];
  let i = 0;
  while (i + 7 <= data.length) {
    if (data[i] !== 0xff || (data[i + 1] & 0xf0) !== 0xf0) throw new Error(`ADTS sync lost at ${i}`);
    const protectionAbsent = data[i + 1] & 0x01;
    const frameLen = ((data[i + 3] & 0x03) << 11) | (data[i + 4] << 3) | (data[i + 5] >> 5);
    const hdr = protectionAbsent ? 7 : 9;
    if (frameLen <= hdr || i + frameLen > data.length) throw new Error(`Invalid ADTS length ${frameLen} at ${i}`);
    frames.push(data.subarray(i + hdr, i + frameLen));
    i += frameLen;
  }
  if (!frames.length || i !== data.length) throw new Error(`Incomplete ADTS data at ${i}`);
  const profile = (data[2] >> 6) & 0x03;
  const freqIndex = (data[2] >> 2) & 0x0f;
  const channels = ((data[2] & 0x01) << 2) | (data[3] >> 6);
  const RATES = [96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350];
  const rate = RATES[freqIndex];
  const aot = profile + 1;
  const asc = Buffer.from([(aot << 3) | (freqIndex >> 1), ((freqIndex & 1) << 7) | (channels << 3)]);
  console.log(`ADTS: ${frames.length} frames, ${rate} Hz, ${channels} ch, aot=${aot}`);

  // ── byte-exact mirror of fmp4.rs audio boxes ────────────────────────────────
  const u16 = (v) => { const b = Buffer.alloc(2); b.writeUInt16BE(v); return b; };
  const u32 = (v) => { const b = Buffer.alloc(4); b.writeUInt32BE(v >>> 0); return b; };
  const u64 = (v) => { const b = Buffer.alloc(8); b.writeBigUInt64BE(BigInt(v)); return b; };
  const i32 = (v) => { const b = Buffer.alloc(4); b.writeInt32BE(v); return b; };
  const box = (name, content) => Buffer.concat([u32(8 + content.length), Buffer.from(name), content]);
  const fullbox = (name, version, flags, content) =>
    Buffer.concat([u32(12 + content.length), Buffer.from(name), Buffer.from([version]), Buffer.from([(flags >> 16) & 0xff, (flags >> 8) & 0xff, flags & 0xff]), content]);
  const matrix = Buffer.concat([0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x40000000].map(u32));
  const descriptor = (tag, payload) => Buffer.concat([Buffer.from([tag, payload.length]), payload]);

  const ftyp = box("ftyp", Buffer.concat([Buffer.from("isom"), u32(0x200), Buffer.from("isomiso2avc1mp41")]));
  const mvhd = fullbox("mvhd", 0, 0, Buffer.concat([u32(0), u32(0), u32(90000), u32(0), u32(0x00010000), u16(0x0100), Buffer.alloc(10), matrix, Buffer.alloc(24), u32(2)]));
  const tkhd = fullbox("tkhd", 0, 3, Buffer.concat([u32(0), u32(0), u32(2), u32(0), u32(0), Buffer.alloc(8), u16(0), u16(1), u16(0x0100), u16(0), matrix, u32(0), u32(0)]));
  const mdhd = fullbox("mdhd", 0, 0, Buffer.concat([u32(0), u32(0), u32(rate), u32(0), u16(0x55c4), u16(0)]));
  const hdlr = fullbox("hdlr", 0, 0, Buffer.concat([u32(0), Buffer.from("soun"), Buffer.alloc(12), Buffer.alloc(1)]));
  const smhd = fullbox("smhd", 0, 0, Buffer.alloc(4));
  const dref = fullbox("dref", 0, 0, Buffer.concat([u32(1), fullbox("url ", 0, 1, Buffer.alloc(0))]));
  const dinf = box("dinf", dref);
  const dsi = descriptor(0x05, asc);
  const dcd = descriptor(0x04, Buffer.concat([Buffer.from([0x40, 0x15]), Buffer.alloc(3), u32(0), u32(0), dsi]));
  const slc = descriptor(0x06, Buffer.from([0x02]));
  const es = descriptor(0x03, Buffer.concat([u16(0), Buffer.alloc(1), dcd, slc]));
  const esds = fullbox("esds", 0, 0, es);
  const mp4aContent = Buffer.concat([Buffer.alloc(6), u16(1), Buffer.alloc(8), u16(channels), u16(16), u16(0), u16(0), u32(rate << 16), esds]);
  const mp4a = Buffer.concat([u32(8 + mp4aContent.length), Buffer.from("mp4a"), mp4aContent]);
  const stsd = fullbox("stsd", 0, 0, Buffer.concat([u32(1), mp4a]));
  const stbl = box("stbl", Buffer.concat([stsd, fullbox("stts", 0, 0, u32(0)), fullbox("stsc", 0, 0, u32(0)), fullbox("stsz", 0, 0, Buffer.concat([u32(0), u32(0)])), fullbox("stco", 0, 0, u32(0))]));
  const minf = box("minf", Buffer.concat([smhd, dinf, stbl]));
  const mdia = box("mdia", Buffer.concat([mdhd, hdlr, minf]));
  const trak = box("trak", Buffer.concat([tkhd, mdia]));
  const mvex = box("mvex", fullbox("trex", 0, 0, Buffer.concat([u32(2), u32(1), u32(1024), u32(0), u32(0)])));
  const init = Buffer.concat([ftyp, box("moov", Buffer.concat([mvhd, trak, mvex]))]);

  function audioFragment(seq, bdt, payloads) {
    const mfhd = fullbox("mfhd", 0, 0, u32(seq));
    const tfhd = fullbox("tfhd", 0, 0x020000, u32(2));
    const tfdt = fullbox("tfdt", 1, 0, u64(bdt));
    const n = payloads.length;
    const trunSize = 12 + 4 + 4 + n * 8;
    const trafSize = 8 + tfhd.length + tfdt.length + trunSize;
    const moofSize = 8 + 16 + trafSize;
    const dataOffset = moofSize + 8;
    const trunC = Buffer.concat([u32(n), i32(dataOffset), ...payloads.map((p) => Buffer.concat([u32(1024), u32(p.length)]))]);
    const trun = fullbox("trun", 0, 0x000001 | 0x000100 | 0x000200, trunC);
    const traf = box("traf", Buffer.concat([tfhd, tfdt, trun]));
    const moof = box("moof", Buffer.concat([mfhd, traf]));
    if (moof.length !== moofSize) throw new Error(`moof size mismatch ${moof.length} vs ${moofSize}`);
    return Buffer.concat([moof, box("mdat", Buffer.concat(payloads))]);
  }

  const perFrag = Math.floor(rate / 1024) + 1;
  const parts = [init];
  let bdt = 0;
  let seq = 1;
  for (let s = 0; s < frames.length; s += perFrag) {
    const chunk = frames.slice(s, s + perFrag);
    parts.push(audioFragment(seq++, bdt, chunk));
    bdt += 1024 * chunk.length;
  }
  const file = Buffer.concat(parts);
  const probe = mediaCommand("ffprobe", ["-show_entries", "stream=codec_name,sample_rate", "-of", "csv=p=0", "pipe:0"], file).toString();
  if (!probe.includes("aac") || !probe.includes(String(rate))) throw new Error(`ffprobe mismatch: ${probe}`);
  mediaCommand("ffmpeg", ["-xerror", "-i", "pipe:0", "-f", "null", "-"], file);
  console.log("ffprobe + decode: clean");
  return file;
}

export async function audioMse(page) {
  const file = makeAudio();
  const out = await page.evaluate(async b64 => {
    const mime = 'audio/mp4; codecs="mp4a.40.2"';
    if (!window.MediaSource?.isTypeSupported(mime)) return { unsupported: true, mime };
    const bytes = Uint8Array.from(atob(b64), ch => ch.charCodeAt(0));
    const audio = document.createElement("audio");
    const ms = new MediaSource();
    const url = URL.createObjectURL(ms);
    const ctx = new AudioContext();
    let sb;

    // Subscribe before each operation, including synchronous throws/rejections.
    // A SourceBuffer error can still be followed by updateend; never count it as success.
    async function until(label, operation) {
      const listeners = new AbortController();
      const options = { signal: listeners.signal };
      let timer;
      const failure = new Promise((_, reject) => {
        const fail = reason => reject(new Error(`${label}: ${reason}; audio state ${audio.readyState}, MSE ${ms.readyState}`));
        timer = setTimeout(() => fail("timed out after 10000 ms"), 10_000);
        audio.addEventListener("error", () => fail(audio.error?.message || "audio error"), options);
        ms.addEventListener("sourceclose", () => fail("source closed"), options);
        sb?.addEventListener("error", () => fail("append error"), options);
        sb?.addEventListener("abort", () => fail("append aborted"), options);
      });
      try { return await Promise.race([failure, operation(options)]); }
      finally { clearTimeout(timer); listeners.abort(); }
    }

    try {
      await until("sourceopen", options => new Promise(resolve => {
        ms.addEventListener("sourceopen", resolve, options);
        audio.src = url;
      }));
      sb = ms.addSourceBuffer(mime);
      await until("updateend", options => new Promise(resolve => {
        sb.addEventListener("updateend", resolve, options);
        sb.appendBuffer(bytes);
      }));
      const buffered = sb.buffered.length ? sb.buffered.end(0) - sb.buffered.start(0) : 0;
      const analyser = ctx.createAnalyser();
      analyser.fftSize = 256;
      ctx.createMediaElementSource(audio).connect(analyser).connect(ctx.destination);
      const samples = new Uint8Array(analyser.frequencyBinCount);
      let meterMax = 0;
      await until("playback start", () => Promise.all([audio.play(), ctx.resume()]));
      const t1 = audio.currentTime;
      const t2 = await until("clock advance and sine level", options => new Promise(resolve => {
        audio.addEventListener("timeupdate", () => {
          analyser.getByteTimeDomainData(samples);
          let sum = 0;
          for (const sample of samples) sum += ((sample - 128) / 128) ** 2;
          const rms = Math.sqrt(sum / samples.length);
          meterMax = Math.max(meterMax, rms);
          // Require a live signal in the third fragment, not just a peak at startup.
          if (audio.currentTime >= 2.4 && audio.currentTime > t1 + 0.5 && rms > 0.05 && audio.readyState >= 3) {
            resolve(audio.currentTime);
          }
        }, options);
      }));
      return {
        buffered_s: Number(buffered.toFixed(3)), t1_s: Number(t1.toFixed(3)), t2_s: Number(t2.toFixed(3)),
        advancing: t2 > t1 + 0.5, meter_max: Number(meterMax.toFixed(3)), meter_alive: meterMax > 0.05,
        ready_state: audio.readyState, errors: [],
      };
    } finally {
      audio.pause();
      URL.revokeObjectURL(url);
      await ctx.close();
    }
  }, file.toString("base64"));
  return { ...out, PASS: !out.unsupported && out.buffered_s > 2.9 && out.advancing && out.meter_alive && out.ready_state >= 3 };
}
