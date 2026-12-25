// Mikrofonen till skrivbordet: 20 ms i taget, som Opus. Webbläsare utan
// ljudkodare skickar 24 kHz okomprimerat i stället (384 kbit/s).
// Filen är både sidans modul och det som körs i ljudtråden.

if (typeof AudioWorkletProcessor !== 'undefined') {
  registerProcessor('tunnelo-mikrofon', class extends AudioWorkletProcessor {
    constructor(o) {
      super();
      this.steg = sampleRate / o.processorOptions.takt;
      this.ut = new Float32Array(o.processorOptions.takt / 50);
      this.n = 0; this.pos = 0; this.sist = 0; this.lag = 0;
    }
    process([in_]) {
      const p = in_[0];
      if (!p) return true;
      const buf = new Float32Array(p.length + 1);
      buf[0] = this.sist;
      // Halveras takten jämnas grannarna ut först, annars viker sig diskanten.
      for (let i = 0; i < p.length; i++) { buf[i + 1] = this.steg > 1.5 ? (p[i] + this.lag) / 2 : p[i]; this.lag = p[i]; }
      this.sist = buf[p.length];
      for (; this.pos < p.length; this.pos += this.steg) {
        const i = Math.floor(this.pos), d = this.pos - i;
        this.ut[this.n++] = buf[i] * (1 - d) + buf[i + 1] * d;
        if (this.n === this.ut.length) { this.port.postMessage(this.ut); this.n = 0; }
      }
      this.pos -= p.length;
      return true;
    }
  });
}

const OPUS = 1, RA = 2;

async function kodare(skicka) {
  const grund = {codec: 'opus', sampleRate: 48000, numberOfChannels: 1, bitrate: 40000};
  for (const k of [{...grund, opus: {application: 'voip', frameDuration: 20000}}, grund]) {
    try {
      if (!(await AudioEncoder.isConfigSupported(k)).supported) continue;
      const e = new AudioEncoder({
        output: (b) => { const d = new Uint8Array(b.byteLength); b.copyTo(d); skicka(OPUS, d); },
        error: (x) => console.warn('skarm: mikrofon', x),
      });
      e.configure(k);
      return e;
    } catch (x) { /* saknas, eller klarar inte inställningen */ }
  }
  return null;
}

// skicka(typ, byte) får varje paket. slut() anropas om mikrofonen försvinner.
// Returnerar en funktion som stänger av.
export async function starta(skicka, slut) {
  const ljud = await navigator.mediaDevices.getUserMedia({audio: {echoCancellation: true, noiseSuppression: true, autoGainControl: true}});
  const ctx = new AudioContext();
  let kod = null;
  const stang = () => {
    ljud.getTracks().forEach((t) => { t.onended = null; t.stop(); });
    if (kod && kod.state !== 'closed') kod.close();
    if (ctx.state !== 'closed') ctx.close();
    skicka(0, new Uint8Array());
  };
  try {
    await ctx.resume();
    await ctx.audioWorklet.addModule(import.meta.url);
    kod = await kodare(skicka);
    const nod = new AudioWorkletNode(ctx, 'tunnelo-mikrofon', {numberOfOutputs: 0, channelCount: 1, channelCountMode: 'explicit',
      processorOptions: {takt: kod ? 48000 : 24000}});
    let tid = 0;
    nod.port.onmessage = ({data}) => {
      if (kod) {
        if (kod.state !== 'configured') return;
        const d = new AudioData({format: 'f32-planar', sampleRate: 48000, numberOfFrames: data.length, numberOfChannels: 1, timestamp: tid, data});
        tid += 20000;
        kod.encode(d); d.close();
      } else {
        const d = new DataView(new ArrayBuffer(data.length * 2));
        data.forEach((v, i) => d.setInt16(i * 2, Math.max(-1, Math.min(1, v)) * 32767, true));
        skicka(RA, new Uint8Array(d.buffer));
      }
    };
    ctx.createMediaStreamSource(ljud).connect(nod);
    ljud.getTracks().forEach((t) => { t.onended = () => { stang(); slut(); }; });
  } catch (x) { stang(); throw x; }
  return stang;
}
