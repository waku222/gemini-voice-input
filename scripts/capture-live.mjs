/**
 * 公式 SDK（@google/genai）が Gemini Live と実際にやりとりする電文を採取する。
 *
 * Electron 版と同じ設定（VERBATIM・ja-JP・手動 VAD）で 1 回口述したことにし、
 * ws の送受信をすべて JSON Lines で書き出す。Rust 側はこれを期待値にする。
 *
 * 使い方:
 *   GEMINI_API_KEY=… node scripts/capture-live.mjs <WAV> <出力.jsonl>
 *   （ws と @google/genai が要る: npm install ws @google/genai）
 *   CAPTURE_STREAM_END=0 … activityEnd のあとの audioStreamEnd を送らない
 *
 * キーは記録しない（書き出す直前に、出力の全体からキーの文字列を伏せる）。音声の base64 は先頭だけ残す。
 * 出力には文字起こしの結果と辞書の語が入る。人に渡す前に中身を見ること。
 */
import WebSocket from 'ws';
import { GoogleGenAI, Modality, AudioTranscriptionConfigMode } from '@google/genai';
import { readFileSync, writeFileSync } from 'node:fs';

const [, , input, output] = process.argv;
if (!input || !output) {
    console.error('使い方: node scripts/capture-live.mjs <WAV> <出力.jsonl>');
    process.exit(2);
}
const apiKey = process.env.GEMINI_API_KEY;
if (!apiKey) {
    console.error('環境変数 GEMINI_API_KEY がありません。');
    process.exit(2);
}
const SEND_STREAM_END = process.env.CAPTURE_STREAM_END !== '0';

const lines = [];
const t0 = Date.now();
const mask = (s) => s.replaceAll(apiKey, '<KEY>');
const shorten = (obj) => JSON.parse(JSON.stringify(obj), (k, v) =>
    (k === 'data' && typeof v === 'string' && v.length > 24) ? `${v.slice(0, 16)}…(${v.length}文字)` : v);
const record = (dir, frame, payload) => {
    let parsed = null;
    try { parsed = JSON.parse(payload); } catch { /* JSON でない */ }
    lines.push({ ms: Date.now() - t0, dir, frame, json: parsed ? shorten(parsed) : null,
        raw: parsed ? undefined : mask(String(payload)).slice(0, 200) });
};

// 送信: SDK は文字列で送る
const origSend = WebSocket.prototype.send;
let urlLogged = false;
WebSocket.prototype.send = function (data, ...rest) {
    if (!urlLogged) {
        lines.push({ ms: Date.now() - t0, dir: 'url', raw: mask(this.url) });
        urlLogged = true;
    }
    record('send', typeof data === 'string' ? 'text' : 'binary', typeof data === 'string' ? data : Buffer.from(data).toString('utf8'));
    return origSend.call(this, data, ...rest);
};
// 受信: ws 8 は emit('message', data, isBinary)
const origEmit = WebSocket.prototype.emit;
WebSocket.prototype.emit = function (event, ...args) {
    if (event === 'message') {
        const [data, isBinary] = args;
        record('recv', isBinary ? 'binary' : 'text', Buffer.from(data).toString('utf8'));
    } else if (event === 'close') {
        lines.push({ ms: Date.now() - t0, dir: 'close', raw: `${args[0]} ${String(args[1] ?? '')}` });
    }
    return origEmit.call(this, event, ...args);
};

// WAV の data チャンクを取り出す（make-fixtures.sh が 16kHz・モノラル・16bit で作っている）
const buf = readFileSync(input);
const marker = buf.indexOf('data', 12, 'ascii');
const pcm = buf.subarray(marker + 8, marker + 8 + buf.readUInt32LE(marker + 4));

let finished;
const done = new Promise((r) => { finished = r; });
const ai = new GoogleGenAI({ apiKey });
const session = await ai.live.connect({
    model: 'gemini-transcribe-live-1',
    config: {
        responseModalities: [Modality.TEXT],
        inputAudioTranscription: {
            languageCodes: ['ja-JP'],
            mode: AudioTranscriptionConfigMode.VERBATIM,
            customVocabulary: ['サンプルAIナビ', '品質管理委員会'],
        },
        realtimeInputConfig: { automaticActivityDetection: { disabled: true } },
    },
    callbacks: {
        onmessage: (m) => { if (m.serverContent?.generationComplete) finished(); },
        onerror: (e) => console.error('エラー:', mask(String(e.message))),
        onclose: () => finished(),
    },
});

session.sendRealtimeInput({ activityStart: {} });
for (let off = 0; off < pcm.length; off += 3200) {
    session.sendRealtimeInput({ audio: { data: pcm.subarray(off, off + 3200).toString('base64'), mimeType: 'audio/pcm;rate=16000' } });
    await new Promise((r) => setTimeout(r, 100));
}
session.sendRealtimeInput({ activityEnd: {} });
if (SEND_STREAM_END) session.sendRealtimeInput({ audioStreamEnd: true });

await Promise.race([done, new Promise((r) => setTimeout(r, 10_000))]);
session.close();
await new Promise((r) => setTimeout(r, 300));

writeFileSync(output, mask(lines.map((l) => JSON.stringify(l)).join('\n')) + '\n');
console.log(`${lines.length} 行を書き出しました: ${output}`);
process.exit(0);
