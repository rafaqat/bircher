// Stands in for llama-server in tests/llm.rs. The file given as --model is JSON that says what to do:
//   { "exit": 1, "stderr": "..." }      stop at once
//   { "loadMs": 300 }                    answer /health with 503 for that time
//   { "reply": { ... } }                 the body of each answer to /v1/chat/completions
//   { "replyMs": 300 }                   wait that long before each answer
// An answer also waits while the file <model>.hold is there: a test then looks at the app in the middle of a
// request, for as long as it needs. A number in the file makes only the requests from that number wait (the
// count of <model>.requests).
//   { "dropRequest": true }              end the process when a request comes
//   { "ignoreSigterm": true }            do not end on SIGTERM
// A request to /v1/embeddings gets one embedding for each text: a count of the words of the text, so that two
// texts with the same words are near. A word counts by its first six letters, and a word of fewer than four
// letters does not count. The instruction before "Query:" does not count.
// It writes <model>.pid, <model>.args.json, <model>.request.json and <model>.requests (how many requests
// came to all servers of this model file).
// A request with the header `X-From-Curlrc` gets status 500: the core must not read the user's curl settings.
import { createServer } from "node:http";
import { existsSync, readFileSync, writeFileSync } from "node:fs";

const args = process.argv.slice(2);
const value = (name) => args[args.indexOf(name) + 1];
const model = value("--model");
const plan = JSON.parse(readFileSync(model, "utf8"));
writeFileSync(`${model}.pid`, String(process.pid));
writeFileSync(`${model}.args.json`, JSON.stringify({ args, env: Object.keys(process.env).sort() }));
console.error("fake llama-server: loading");
if (plan.exit !== undefined) {
  console.error(plan.stderr ?? "");
  process.exit(plan.exit);
}

// A test starts one server for each job: the count goes on from the last server.
let requests = existsSync(`${model}.requests`) ? Number(readFileSync(`${model}.requests`, "utf8")) : 0;
const readyAt = Date.now() + (plan.loadMs ?? 0);
const send = (res, status, body) => {
  res.writeHead(status, { "Content-Type": "application/json" });
  res.end(JSON.stringify(body));
};
const embedding = (text) => {
  const counts = new Array(1024).fill(0);
  for (const word of text.split("Query:").pop().toLowerCase().match(/[a-z0-9]{4,}/g) ?? []) {
    let place = 0;
    for (const letter of word.slice(0, 6)) place = (place * 31 + letter.charCodeAt(0)) % 251;
    counts[place] += 1;
  }
  // A text with no word that counts: its own direction.
  if (counts.every((count) => count === 0)) counts[255] = 1;
  return counts;
};
createServer((req, res) => {
  if (req.url === "/health") {
    return Date.now() >= readyAt
      ? send(res, 200, { status: "ok" })
      : send(res, 503, { error: { message: "Loading model", type: "unavailable_error", code: 503 } });
  }
  let body = "";
  req.on("data", (chunk) => (body += chunk));
  req.on("end", () => {
    const number = ++requests;
    writeFileSync(`${model}.requests`, String(number));
    writeFileSync(`${model}.request.json`, JSON.stringify({ url: req.url, headers: req.headers, body: JSON.parse(body) }));
    if (plan.dropRequest) {
      console.error("fake llama-server: out of memory");
      process.exit(134);
    }
    if (req.headers["x-from-curlrc"]) {
      return send(res, 500, { error: { message: "the request has a header from ~/.curlrc" } });
    }
    const reply =
      req.url === "/v1/embeddings" && plan.reply === undefined
        ? { data: JSON.parse(body).input.map((text, index) => ({ object: "embedding", index, embedding: embedding(text) })) }
        : plan.reply;
    const held = () => {
      try {
        return number >= Number(readFileSync(`${model}.hold`, "utf8"));
      } catch {
        return false;
      }
    };
    const answer = () => (held() ? setTimeout(answer, 20) : send(res, plan.status ?? 200, reply));
    setTimeout(answer, plan.replyMs ?? 0);
  });
}).listen(value("--host"));
process.on("SIGTERM", () => plan.ignoreSigterm || process.exit(0));
