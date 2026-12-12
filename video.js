const Film = (() => {
  const sampleRate = 48000,
    fps = 30;
  const frames = new Map();
  const micros = (i) => Math.round((i * 1e6) / fps);
  const wait = () => new Promise((r) => setTimeout(r, 0));
  const stallMs = 12000;
  const stalled = () => Error("Encoding stalled. Save the project and retry the export in a current desktop browser.");
  async function drain(encoder, limit, signal) {
    let pending = encoder.encodeQueueSize;
    let since = performance.now();
    while (pending > limit && encoder.state !== "closed") {
      signal.throwIfAborted();
      if (performance.now() - since >= stallMs) throw stalled();
      await wait();
      if (encoder.encodeQueueSize < pending) since = performance.now();
      pending = encoder.encodeQueueSize;
    }
  }
  async function flush(encoder, signal) {
    signal.throwIfAborted();
    let timer, cancel;
    try {
      const deadline = new Promise((_, reject) => {
        timer = setTimeout(() => reject(stalled()), stallMs);
        cancel = () => reject(signal.reason);
        signal.addEventListener("abort", cancel, { once: true });
      });
      await Promise.race([encoder.flush(), deadline]);
      signal.throwIfAborted();
    } finally {
      clearTimeout(timer);
      signal.removeEventListener("abort", cancel);
    }
  }
  function bytes(data) {
    return Uint8Array.from(atob(data.split(",")[1]), (c) => c.charCodeAt(0));
  }
  function wav(samples) {
    const view = new DataView(new ArrayBuffer(44 + samples.length * 2));
    const str = (pos, v) => Array.from(v).forEach((x, i) => view.setUint8(pos + i, x.charCodeAt(0)));
    const u32 = (i, n) => view.setUint32(i, n, true),
      u16 = (i, n) => view.setUint16(i, n, true);
    str(0, "RIFF");
    u32(4, view.byteLength - 8);
    str(8, "WAVEfmt ");
    u32(16, 16);
    u16(20, 1);
    u16(22, 1);
    u32(24, sampleRate);
    u32(28, sampleRate * 2);
    u16(32, 2);
    u16(34, 16);
    str(36, "data");
    u32(40, samples.length * 2);
    samples.forEach((x, i) => view.setInt16(44 + i * 2, Math.round(32767 * Math.max(-1, Math.min(1, x))), true));
    return new Blob([view.buffer], { type: "audio/wav" });
  }
  async function decode(data) {
    const ctx = new OfflineAudioContext(1, 1, sampleRate);
    const buf = await ctx.decodeAudioData(bytes(data).buffer);
    const mono = new Float32Array(buf.length);
    for (let i = 0; i < buf.numberOfChannels; i++) {
      const ch = buf.getChannelData(i);
      for (let j = 0; j < ch.length; j++) mono[j] += ch[j] / buf.numberOfChannels;
    }
    let peak = 0;
    for (const x of mono) peak = Math.max(peak, Math.abs(x));
    if (!(peak > 0.001)) throw Error("This recording appears silent. Check your microphone.");
    if (buf.duration > 180) throw Error("Split this recording into shorter scenes.");
    const scale = Math.min(0.72 / peak, 8);
    for (let i = 0; i < mono.length; i++) mono[i] *= scale;
    return mono;
  }
  async function soundtrack(p, timeline) {
    const track = new Float32Array(timeline.frames * 1600);
    for (const [i, s] of p.scenes.entries()) {
      const audio = await decode(s.audio.data);
      if (Math.abs(audio.length / sampleRate - s.audio.seconds) > 0.15)
        throw Error("The recording duration changed for " + s.id + ". Import it again.");
      track.set(audio, timeline.scenes[i].frame * 1600);
    }
    return track;
  }
  async function pictures(s, spec, timing, progress, signal) {
    const key = JSON.stringify([spec, timing.frames, timing.cues]);
    const prev = frames.get(s.id);
    if (prev?.key === key) {
      progress(1, true);
      return prev.chunks;
    }
    await Stage.load(s);
    const canvas = document.createElement("canvas");
    canvas.width = 1920;
    canvas.height = 1080;
    // Every frame is read back for encoding. Avoid a GPU readback queue that
    // can stall after the first frame even with a supported H.264 profile.
    canvas.getContext("2d", { willReadFrequently: true });
    const config = {
      codec: "avc1.420028",
      width: 1920,
      height: 1080,
      bitrate: 8000000,
      framerate: fps,
      latencyMode: "realtime",
      avc: { format: "avc" },
    };
    const software = { ...config, hardwareAcceleration: "prefer-software" };
    const preferred = await VideoEncoder.isConfigSupported(software).catch(() => null);
    if (!preferred?.supported && !(await VideoEncoder.isConfigSupported(config)).supported)
      throw Error("1080p H.264 unavailable. Use a current desktop Chrome or Edge installation with video encoding enabled.");
    let failure;
    const chunks = [];
    const enc = new VideoEncoder({
      error: (e) => (failure = e),
      output: (chunk, meta) => {
        const data = new Uint8Array(chunk.byteLength);
        chunk.copyTo(data);
        chunks.push({ data, type: chunk.type, meta, timestamp: chunk.timestamp });
      },
    });
    try {
      enc.configure(preferred?.supported ? software : config);
      for (let i = 0; i < timing.frames; i++) {
        if (enc.encodeQueueSize > 5 && !failure) await drain(enc, 5, signal);
        if (failure) throw failure;
        signal.throwIfAborted();
        Stage.draw(canvas, spec, timing, i / fps);
        const frame = new VideoFrame(canvas, { timestamp: micros(i), duration: micros(i + 1) - micros(i) });
        try {
          enc.encode(frame, { keyFrame: i % 60 === 0 });
        } finally {
          frame.close();
        }
        if (i % 10 === 0) {
          progress(i / timing.frames, false);
          await wait();
        }
      }
      await flush(enc, signal);
      if (failure) throw failure;
      if (chunks.length !== timing.frames || chunks.some((c, i) => c.timestamp !== micros(i)))
        throw Error("The encoder dropped or reordered frames. Retry with hardware acceleration disabled.");
      frames.set(s.id, { key, chunks });
      return chunks;
    } finally {
      if (enc.state !== "closed") enc.close();
    }
  }
  async function render(p, progress, signal) {
    const problems = Outputs.issueList(p);
    if (problems.length) throw Error(problems.join(" "));
    const tl = Project.timeline(p, true);
    if (tl.total > 600) throw Error("Export in sections of ten minutes or less.");
    if (!window.VideoEncoder || !window.AudioEncoder) throw Error("Open in current desktop Chrome or Edge for MP4.");
    const audio = { sampleRate, numberOfChannels: 1, bitrate: 128000, codec: "mp4a.40.2" };
    const codec = (await AudioEncoder.isConfigSupported(audio)).supported ? "aac" : "opus";
    if (codec === "opus") audio.codec = "opus";
    if (!(await AudioEncoder.isConfigSupported(audio)).supported) throw Error("No compatible audio encoder.");
    const track = await soundtrack(p, tl);
    const target = new Mp4Muxer.ArrayBufferTarget();
    const mux = new Mp4Muxer.Muxer({
      target,
      video: { codec: "avc", width: 1920, height: 1080, frameRate: fps },
      audio: { codec, sampleRate, numberOfChannels: 1 },
      fastStart: "in-memory",
      firstTimestampBehavior: "offset",
    });
    const reused = [];
    for (const [i, s] of p.scenes.entries()) {
      const clock = tl.scenes[i];
      await Stage.prepare(p, s);
      const chunks = await pictures(
        s,
        Stage.plan(p, s),
        clock,
        (fraction, cached) => {
          if (cached) reused.push(s.id);
          progress("Scene " + (i + 1) + " of " + p.scenes.length + "   " + Math.floor(fraction * 100) + "%");
        },
        signal,
      );
      chunks.forEach(({ data, type, meta }, j) => {
        const k = clock.frame + j;
        mux.addVideoChunkRaw(data, type, micros(k), micros(k + 1) - micros(k), meta);
      });
    }
    progress("Encoding narration…");
    let failure;
    const enc = new AudioEncoder({ output: (chunk, meta) => mux.addAudioChunk(chunk, meta), error: (e) => (failure = e) });
    try {
      enc.configure(audio);
      const stride = codec === "opus" ? 960 : 1024;
      for (let i = 0; i < track.length; i += stride) {
        if (enc.encodeQueueSize > 32 && !failure) await drain(enc, 32, signal);
        if (failure) throw failure;
        signal.throwIfAborted();
        const data = track.subarray(i, i + stride);
        const block = new AudioData({
          data,
          format: "f32",
          sampleRate,
          numberOfChannels: 1,
          numberOfFrames: data.length,
          timestamp: Math.round((i * 1e6) / sampleRate),
        });
        try {
          enc.encode(block);
        } finally {
          block.close();
        }
      }
      await flush(enc, signal);
      if (failure) throw failure;
    } finally {
      if (enc.state !== "closed") enc.close();
    }
    mux.finalize();
    return { blob: new Blob([target.buffer], { type: "video/mp4" }), wav: wav(track), codec, reused };
  }
  return { render, decode, wav, clear: () => frames.clear() };
})();
