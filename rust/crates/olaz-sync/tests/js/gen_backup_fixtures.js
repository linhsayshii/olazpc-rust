// Regenerates backup_golden.json with VNG's own libzproto_backup WASM (not in this repo):
//   node gen_backup_fixtures.js <libzproto_backup_wasm_bg.wasm> > ../fixtures/backup_golden.json
const fs = require('fs'), path = require('path');
(0, eval)(fs.readFileSync(path.join(__dirname, '../../../../..', 'Sources/Olaz/JSModules/zalo-zproto-backup.js'), 'utf8'));
const B = globalThis.ZaloZprotoBackup;
B.init(new Uint8Array(fs.readFileSync(process.argv[2])));
const seq = (n, s) => Buffer.from(Array.from({ length: n }, (_, i) => (i * 7 + s) & 255));
const hex = b => Buffer.from(b).toString('hex');
const out = [[32, 32, 64, 0], [32, 32, 64, 5], [16, 8, 32, 200]].map(([n, s, k, p], i) => {
  const nonce = seq(n, i + 1), salt = seq(s, i + 91), key = seq(k, i + 33), plain = seq(p, i);
  B.start(nonce, salt, key);
  return { nonce: hex(nonce), salt: hex(salt), key: hex(key), plain: hex(plain), cipher: hex(B.encrypt(plain)) };
});
console.log(JSON.stringify(out, null, 1));
