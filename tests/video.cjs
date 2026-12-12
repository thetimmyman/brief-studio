// Synthetic WebCodecs fixtures run the same public render entry point as the editor.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const vm = require("node:vm");
const test = require("node:test");
const source = fs.readFileSync(require.resolve("../video.js"), "utf8");

function fixture({ support = "both", stalled, cancel } = {}) {
  const requested = [], closed = [], ctx = [], abort = new AbortController();
  const scene = { id: "cover", audio: { seconds: 1, data: "data:audio/wav;base64,AA==" } };
  const timing = { frames: 40, frame: 0 };
  let now = 0, count = 0;
  class Frame {
    constructor(canvas, init) { this.timestamp = init?.timestamp; }
    close() {}
  }
  class Encoder {
    constructor(opts) {
      this.callbacks = opts;
      this.encodeQueueSize = 0;
      this.state = "configured";
    }
    static async isConfigSupported(config) {
      return { supported: !config.width || (support !== "neither" && (!config.hardwareAcceleration || support === "both")) };
    }
    configure(config) {
      this.kind = config.width ? "video" : "audio";
      if (this.kind === "video") requested.push(config.hardwareAcceleration ?? "default");
    }
    encode(frame) {
      if (stalled === this.kind + " queue") this.encodeQueueSize++;
      else this.callbacks.output({ byteLength: 0, copyTo() {}, timestamp: frame.timestamp, type: "key" });
    }
    flush() {
      if (stalled !== this.kind + " flush") return Promise.resolve();
      if (cancel) queueMicrotask(() => abort.abort());
      return new Promise(() => {});
    }
    close() { this.state = "closed"; closed.push(this.kind); }
  }
  const Film = vm.runInNewContext(source + "\nFilm", {
    Blob, atob, window: { VideoEncoder: Encoder, AudioEncoder: Encoder },
    VideoFrame: Frame, AudioData: Frame, VideoEncoder: Encoder, AudioEncoder: Encoder,
    performance: { now: () => now },
    setTimeout(fn, ms) {
      if (++count > 100) throw Error("Encoder stayed blocked");
      return setImmediate(() => { now += ms || 1000; fn(); });
    },
    clearTimeout: clearImmediate,
    OfflineAudioContext: class {
      async decodeAudioData() {
        return { numberOfChannels: 1, duration: 1, length: 48000, getChannelData: () => new Float32Array(48000).fill(0.4) };
      }
    },
    document: { createElement: () => ({ getContext: (kind, opts) => { ctx.push(opts?.willReadFrequently); return {}; } }) },
    Mp4Muxer: { ArrayBufferTarget: class {}, Muxer: class { addVideoChunkRaw() {} addAudioChunk() {} finalize() {} } },
    Outputs: { issueList: () => [] }, Stage: { load() {}, prepare() {}, draw() {}, plan() { return {}; } },
    Project: { timeline: () => ({ frames: timing.frames, scenes: [timing], total: timing.frames / 30 }) },
  });
  const render = () => Film.render({ scenes: [scene] }, () => {}, abort.signal);
  return { render, requested, closed, ctx };
}

test("use the software H.264 path when available and keep scene reuse", async () => {
  const f = fixture();
  await f.render();
  assert.deepEqual(f.requested, ["prefer-software"]);
  assert.deepEqual(f.ctx, [true]);
  assert.deepEqual([...(await f.render()).reused], ["cover"]);
  assert.deepEqual(f.closed, ["video", "audio", "audio"]);
});
test("a browser with only default H.264 still exports", async () => {
  const f = fixture({ support: "default" });
  await f.render();
  assert.deepEqual(f.requested, ["default"]);
});
test("unsupported H.264 fails clearly", async () => {
  await assert.rejects(fixture({ support: "neither" }).render(), /H\.264 unavailable/);
});
for (const stalled of ["video queue", "video flush", "audio queue", "audio flush"]) {
  test(stalled + " stops on a deadline and releases the codec", { timeout: 2000 }, async () => {
    const f = fixture({ stalled });
    await assert.rejects(f.render(), /encoding stalled/i);
    assert.equal(f.closed.at(-1), stalled.split(" ")[0]);
  });
}
test("cancelling a pending flush does not wait for the stall deadline", { timeout: 2000 }, async () => {
  const f = fixture({ stalled: "video flush", cancel: true });
  await assert.rejects(f.render(), { name: "AbortError" });
  assert.deepEqual(f.closed, ["video"]);
});
