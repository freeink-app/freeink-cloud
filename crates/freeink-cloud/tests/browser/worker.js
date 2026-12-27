// The other side of lib.rs.
let wasm, xhr, answer;
const bytes = (at, len) => new Uint8Array(wasm.memory.buffer, at, len);
const text = (at, len) => new TextDecoder().decode(bytes(at, len));
const env = {
  random: (at, len) => crypto.getRandomValues(bytes(at, len)),
  now: () => performance.now(),
  tell: (at, len) => postMessage(text(at, len)),
  send(method, methodLen, path, pathLen, token, tokenLen, body, bodyLen) {
    xhr = new XMLHttpRequest();
    xhr.open(text(method, methodLen), text(path, pathLen), false);
    xhr.responseType = "arraybuffer";
    if (tokenLen) xhr.setRequestHeader("Authorization", "Bearer " + text(token, tokenLen));
    try {
      xhr.send(bodyLen ? bytes(body, bodyLen).slice() : null);
    } catch {
      return -1;
    }
    answer = new Uint8Array(xhr.response ?? 0);
    return answer.length;
  },
  status: () => xhr.status,
  take: (to) => bytes(to, answer.length).set(answer),
};
WebAssembly.instantiateStreaming(fetch("/client.wasm"), { env }).then((it) => {
  wasm = it.instance.exports;
  wasm.run();
});
