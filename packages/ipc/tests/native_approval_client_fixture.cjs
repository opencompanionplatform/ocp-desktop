// TEST FIXTURE ONLY. This is NOT a native user's consent.
// The real Node process has its OS PID/start/SID verified before Kernel sends
// any offer. Choice can be allow-once ONLY in a synthetic, explicit test.
const net = require("node:net");
const pipe = process.argv[2];
const choice = process.argv[3] === "allow-once" ? "allow-once" : "deny";
const delay = Math.max(0, Math.min(3000, Number(process.argv[4] || 0)));
if (!/^ocp-native-review-[a-f0-9]{32}$/.test(pipe || "")) process.exit(2);
let deadline = Date.now() + 6500;
function connect() {
  if (Date.now() > deadline) { process.exitCode = 4; return; }
  const socket = net.createConnection({ path: "\\\\.\\pipe\\" + pipe });
  let buffer = Buffer.alloc(0);
  let connected = false;
  socket.on("connect", () => { connected = true; });
  socket.on("data", (chunk) => {
    buffer = Buffer.concat([buffer, chunk]);
    if (buffer.length < 4) return;
    const length = buffer.readUInt32BE(0);
    if (!length || length > 4096 || buffer.length > length + 4) {
      socket.destroy(); process.exitCode = 3; return;
    }
    if (buffer.length < length + 4) return;
    let offer;
    try { offer = JSON.parse(buffer.subarray(4).toString("utf8")); }
    catch { socket.destroy(); process.exitCode = 3; return; }
    const response = Buffer.from(JSON.stringify({
      schema: "ocp.native-choice/1",
      nonce: offer.nonce,
      proposalId: offer.proposalId,
      fingerprint: offer.fingerprint,
      choice,
    }), "utf8");
    const header = Buffer.alloc(4);
    header.writeUInt32BE(response.length);
    setTimeout(() => {
      if (!socket.destroyed) socket.end(Buffer.concat([header, response]));
    }, delay);
  });
  socket.on("error", () => {
    if (!connected && Date.now() < deadline) {
      setTimeout(connect, 70);
    } else {
      process.exitCode = 4;
    }
  });
  socket.setTimeout(5000, () => { socket.destroy(); process.exitCode = 5; });
}
connect();
