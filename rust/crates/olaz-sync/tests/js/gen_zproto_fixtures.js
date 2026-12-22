// Golden vectors for `olaz-sync/src/zproto.rs`, made by VNG's own libzproto WASM (the oracle).
//
//   node gen_zproto_fixtures.js <libzproto_wasm_bg.*.wasm> > ../fixtures/zproto_golden.json
//
// The WASM is read from an installed official app (`app.asar`, pc-dist/libs) and is never committed. All keys and
// texts here are fresh and synthetic. Extra mode, the reverse check (Rust encrypts, the WASM decrypts):
//   node gen_zproto_fixtures.js <wasm> verify <rust_vectors.json>
'use strict';
const fs = require('fs');
const path = require('path');
require(path.join(__dirname, '../../../../../Sources/Olaz/JSModules/zalo-zproto-sync.js'));

const [, , wasmPath, mode, vectorsPath] = process.argv;
const S = globalThis.ZaloZprotoSync;
S.init(new Uint8Array(fs.readFileSync(wasmPath)));
const hex = (u8) => Buffer.from(u8).toString('hex');
const unhex = (s) => new Uint8Array(Buffer.from(s, 'hex'));

if (mode === 'verify') {
  let bad = 0;
  const cases = JSON.parse(fs.readFileSync(vectorsPath, 'utf8'));
  for (const c of cases) {
    const out = S.decryptBatch(unhex(c.batch), unhex(c.ikPub), unhex(c.ikPriv), unhex(c.ekPriv), null);
    const got = out.records.map((r) => hex(r.plain));
    if (out.failedCount !== 0 || JSON.stringify(got) !== JSON.stringify(c.plain) || hex(out.session) !== c.session) bad++;
  }
  console.log(`verify: ${cases.length - bad}/${cases.length}`);
  process.exit(bad ? 1 : 0);
}

const cases = [];
for (const [meta, msg] of [
  ['metadata', 'tin nhắn đầu tiên'],
  ['', 'x'],
  ['{"partitions":["oneone/G1"]}', 'Đồng bộ '.repeat(200)],
  ['m'.repeat(300), '\u0000\u0001 binary-ish'],
]) {
  const k = S.generateKeys();
  const ikPub = k.ikPub;
  const ekPub = new Uint8Array(Buffer.from(k.ekPubB64, 'base64'));
  const enc = new TextEncoder();
  const batch = S.createTestRoundTripBatch(ikPub, ekPub, enc.encode(meta), enc.encode(msg));
  const out = S.decryptBatch(batch, ikPub, k.ikPriv, k.ekPriv, null);
  cases.push({
    ikPub: hex(ikPub), ikPriv: hex(k.ikPriv), ekPub: hex(ekPub), ekPriv: hex(k.ekPriv),
    batch: hex(batch), session: hex(out.session), plain: out.records.map((r) => hex(r.plain)),
  });
}
console.log(JSON.stringify(cases, null, 1));
