/* In-process libzproto_backup_wasm host for "Sao lưu tin nhắn từ máy tính" (PC -> mobile backup), JavaScriptCore.
 * The wasm-bindgen glue below is the official shared-worker module `dGpS` (Zalo PC 26.11.10) as shipped, with the
 * webpack `s.d` exports and its async `fetch` init replaced by a synchronous `init(bytes)`. The WASM itself is read
 * from the installed official app.asar (pc-dist/libs/libzproto_backup_wasm_bg.*.wasm); Olaz does not ship it. */
(function (globalScope) {
  'use strict';

  const mod = {};
  const s = { d: function (obj, name, getter) { Object.defineProperty(obj, name, { get: getter, enumerable: true }); } };

  (function (e, t, s) {
    (function(e,r){let i;s.d(t,"d",(function(){return M})),s.d(t,"a",(function(){return _})),s.d(t,"b",(function(){return T}));const n=new Array(128).fill(void 0);function a(e){return n[e]}n.push(void 0,null,!0,!1);let o=n.length;function c(e){o===n.length&&n.push(n.length+1);const t=o;return o=n[t],n[t]=e,t}function l(e,t){try{return e.apply(this,t)}catch(s){i.__wbindgen_export_0(c(s))}}const d="undefined"!=typeof TextDecoder?new TextDecoder("utf-8",{ignoreBOM:!0,fatal:!0}):{decode:()=>{throw Error("TextDecoder not available")}};"undefined"!=typeof TextDecoder&&d.decode();let u=null;function h(){return null!==u&&0!==u.byteLength||(u=new Uint8Array(i.memory.buffer)),u}function g(e,t){return e>>>=0,d.decode(h().subarray(e,e+t))}function p(e){const t=a(e);return function(e){e<132||(n[e]=o,o=e)}(e),t}let m=0;const y="undefined"!=typeof TextEncoder?new TextEncoder("utf-8"):{encode:()=>{throw Error("TextEncoder not available")}},f="function"==typeof y.encodeInto?function(e,t){return y.encodeInto(e,t)}:function(e,t){const s=y.encode(e);return t.set(s),{read:e.length,written:s.length}};let b=null;function S(){return(null===b||!0===b.buffer.detached||void 0===b.buffer.detached&&b.buffer!==i.memory.buffer)&&(b=new DataView(i.memory.buffer)),b}function v(e){return null==e}function M(e,t){try{const r=i.__wbindgen_add_to_stack_pointer(-16);i.zprotoLoggerInitialize(r,e,c(t));var s=S().getInt32(r+0,!0);if(S().getInt32(r+4,!0))throw p(s)}finally{i.__wbindgen_add_to_stack_pointer(16)}}function w(e,t){const s=t(1*e.length,1)>>>0;return h().set(e,s/1),m=e.length,s}function I(e,t){return e>>>=0,h().subarray(e/1,e/1+t)}const _=Object.freeze({Error:1,1:"Error",Warn:2,2:"Warn",Info:3,3:"Info",Debug:4,4:"Debug",Trace:5,5:"Trace"}),C=(Object.freeze({None:0,0:"None",InternalError:10,10:"InternalError",BackupCryptoError:301,301:"BackupCryptoError",BackupEncryptionError:302,302:"BackupEncryptionError",BackupDecryptionError:303,303:"BackupDecryptionError",BackupInvalidInput:304,304:"BackupInvalidInput"}),"undefined"==typeof FinalizationRegistry?{register:()=>{},unregister:()=>{}}:new FinalizationRegistry((e=>i.__wbg_zprotobackupcryptosession_free(e>>>0,1))));class T{__destroy_into_raw(){const e=this.__wbg_ptr;return this.__wbg_ptr=0,C.unregister(this),e}free(){const e=this.__destroy_into_raw();i.__wbg_zprotobackupcryptosession_free(e,0)}constructor(e,t,s){try{const a=i.__wbindgen_add_to_stack_pointer(-16),o=w(e,i.__wbindgen_export_2),l=m,d=w(t,i.__wbindgen_export_2),u=m;i.zprotobackupcryptosession_new(a,o,l,d,u,v(s)?0:c(s));var r=S().getInt32(a+0,!0),n=S().getInt32(a+4,!0);if(S().getInt32(a+8,!0))throw p(n);return this.__wbg_ptr=r>>>0,C.register(this,this.__wbg_ptr,this),this}finally{i.__wbindgen_add_to_stack_pointer(16)}}encryptMessage(e){try{const a=i.__wbindgen_add_to_stack_pointer(-16),o=w(e,i.__wbindgen_export_2),c=m;i.zprotobackupcryptosession_encryptMessage(a,this.__wbg_ptr,o,c);var t=S().getInt32(a+0,!0),s=S().getInt32(a+4,!0),r=S().getInt32(a+8,!0);if(S().getInt32(a+12,!0))throw p(r);var n=I(t,s).slice();return i.__wbindgen_export_1(t,1*s,1),n}finally{i.__wbindgen_add_to_stack_pointer(16)}}decryptMessage(e){try{const a=i.__wbindgen_add_to_stack_pointer(-16),o=w(e,i.__wbindgen_export_2),c=m;i.zprotobackupcryptosession_decryptMessage(a,this.__wbg_ptr,o,c);var t=S().getInt32(a+0,!0),s=S().getInt32(a+4,!0),r=S().getInt32(a+8,!0);if(S().getInt32(a+12,!0))throw p(r);var n=I(t,s).slice();return i.__wbindgen_export_1(t,1*s,1),n}finally{i.__wbindgen_add_to_stack_pointer(16)}}}function E(){const t={wbg:{}};return t.wbg.__wbg_apply_36be6a55257c99bf=function(){return l((function(e,t,s){return c(a(e).apply(a(t),a(s)))}),arguments)},t.wbg.__wbg_buffer_609cc3eee51ed158=function(e){return c(a(e).buffer)},t.wbg.__wbg_call_672a4d21634d4a24=function(){return l((function(e,t){return c(a(e).call(a(t)))}),arguments)},t.wbg.__wbg_call_7cccdd69e0791ae2=function(){return l((function(e,t,s){return c(a(e).call(a(t),a(s)))}),arguments)},t.wbg.__wbg_crypto_ed58b8e10a292839=function(e){return c(a(e).crypto)},t.wbg.__wbg_error_7534b8e9a36f1ab4=function(e,t){let s,r;try{s=e,r=t}finally{i.__wbindgen_export_1(s,r,1)}},t.wbg.__wbg_getRandomValues_bcb4912f16000dc4=function(){return l((function(e,t){a(e).getRandomValues(a(t))}),arguments)},t.wbg.__wbg_length_a446193dc22c12f8=function(e){return a(e).length},t.wbg.__wbg_msCrypto_0a36e2ec3a343d26=function(e){return c(a(e).msCrypto)},t.wbg.__wbg_new_405e22f390576ce2=function(){return c(new Object)},t.wbg.__wbg_new_78feb108b6472713=function(){return c(new Array)},t.wbg.__wbg_new_8a6f238a6ece86ea=function(){return c(new Error)},t.wbg.__wbg_new_a12002a7f91c75be=function(e){return c(new Uint8Array(a(e)))},t.wbg.__wbg_newnoargs_105ed471475aaf50=function(e,t){return c(new Function(g(e,t)))},t.wbg.__wbg_newwithbyteoffsetandlength_d97e637ebe145a9a=function(e,t,s){return c(new Uint8Array(a(e),t>>>0,s>>>0))},t.wbg.__wbg_newwithlength_a381634e90c276d4=function(e){return c(new Uint8Array(e>>>0))},t.wbg.__wbg_node_02999533c4ea02e3=function(e){return c(a(e).node)},t.wbg.__wbg_process_5c1d670bc53614b8=function(e){return c(a(e).process)},t.wbg.__wbg_push_737cfc8c1432c2c6=function(e,t){return a(e).push(a(t))},t.wbg.__wbg_randomFillSync_ab2cfe79ebbf2740=function(){return l((function(e,t){a(e).randomFillSync(p(t))}),arguments)},t.wbg.__wbg_require_79b1e9274cde3c87=function(){return l((function(){return c(e.require)}),arguments)},t.wbg.__wbg_set_3f1d0b984ed272ed=function(e,t,s){a(e)[p(t)]=p(s)},t.wbg.__wbg_set_65595bdd868b3009=function(e,t,s){a(e).set(a(t),s>>>0)},t.wbg.__wbg_stack_0ed75d68575b0f3c=function(e,t){const s=function(e,t,s){if(void 0===s){const s=y.encode(e),r=t(s.length,1)>>>0;return h().subarray(r,r+s.length).set(s),m=s.length,r}let r=e.length,i=t(r,1)>>>0;const n=h();let a=0;for(;a<r;a++){const t=e.charCodeAt(a);if(t>127)break;n[i+a]=t}if(a!==r){0!==a&&(e=e.slice(a)),i=s(i,r,r=a+3*e.length,1)>>>0;const t=h().subarray(i+a,i+r);a+=f(e,t).written,i=s(i,r,a,1)>>>0}return m=a,i}(a(t).stack,i.__wbindgen_export_2,i.__wbindgen_export_3),r=m;S().setInt32(e+4,r,!0),S().setInt32(e+0,s,!0)},t.wbg.__wbg_static_accessor_GLOBAL_88a902d13a557d07=function(){const e=void 0===r?null:r;return v(e)?0:c(e)},t.wbg.__wbg_static_accessor_GLOBAL_THIS_56578be7e9f832b0=function(){const e="undefined"==typeof globalThis?null:globalThis;return v(e)?0:c(e)},t.wbg.__wbg_static_accessor_SELF_37c5d418e4bf5819=function(){const e="undefined"==typeof self?null:self;return v(e)?0:c(e)},t.wbg.__wbg_static_accessor_WINDOW_5de37043a91a9c40=function(){const e="undefined"==typeof window?null:window;return v(e)?0:c(e)},t.wbg.__wbg_subarray_aa9065fa9dc5df96=function(e,t,s){return c(a(e).subarray(t>>>0,s>>>0))},t.wbg.__wbg_versions_c71aa1626a93e0a1=function(e){return c(a(e).versions)},t.wbg.__wbindgen_is_function=function(e){return"function"==typeof a(e)},t.wbg.__wbindgen_is_object=function(e){const t=a(e);return"object"==typeof t&&null!==t},t.wbg.__wbindgen_is_string=function(e){return"string"==typeof a(e)},t.wbg.__wbindgen_is_undefined=function(e){return void 0===a(e)},t.wbg.__wbindgen_memory=function(){return c(i.memory)},t.wbg.__wbindgen_number_new=function(e){return c(e)},t.wbg.__wbindgen_object_clone_ref=function(e){return c(a(e))},t.wbg.__wbindgen_object_drop_ref=function(e){p(e)},t.wbg.__wbindgen_string_new=function(e,t){return c(g(e,t))},t.wbg.__wbindgen_throw=function(e,t){throw new Error(g(e,t))},t}function R(e,t){return i=e.exports,b=null,u=null,i}
    t.init=function(bytes){if(void 0!==i)return i;const inst=new WebAssembly.Instance(new WebAssembly.Module(bytes),E());return R(inst,null)}}).call(this,{},globalScope)
  }).call(globalScope, {}, mod, s);

  const toU8 = (x) => {
    if (x == null) return new Uint8Array(0);
    if (x instanceof Uint8Array) return x;
    if (ArrayBuffer.isView(x)) return new Uint8Array(x.buffer, x.byteOffset, x.byteLength);
    return new Uint8Array(x);
  };

  let session = null;

  globalScope.ZaloZprotoBackup = {
    init(wasmBuffer) {
      mod.init(toU8(wasmBuffer));
      return true;
    },

    /* Official `backup-proto.start`: `new ZprotoBackupCryptoSession(serverNonce, clientSalt, key)`. */
    start(nonceBuf, saltBuf, keyBuf) {
      if (session) { session.free(); session = null; }
      session = new mod.b(toU8(nonceBuf), toU8(saltBuf), toU8(keyBuf));
      return true;
    },

    encrypt(blockBuf) {
      if (!session) throw new Error('backup session not started');
      return session.encryptMessage(toU8(blockBuf));
    },

    decrypt(blockBuf) {
      if (!session) throw new Error('backup session not started');
      return session.decryptMessage(toU8(blockBuf));
    },

    end() {
      if (session) { session.free(); session = null; }
      return true;
    }
  };
})(globalThis);
