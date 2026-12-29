// A driver run as a child process, spoken to over docs/protocol.md: requests out, answers in. Plain Node, no package, for
// the protocol's scenarios (scripts/conformance.mjs) and the Linux driver's own (driver-linux/test/linux.mjs).
// pi-phone's fork (PP-693).

import assert from "node:assert/strict";
import { spawn } from "node:child_process";

const KIND = { hello: 1, request: 2, answer: 3, failure: 4, bytes: 5 };
const MORE = 0x80;
const PIECE = 64 << 10;

/** Message `kind` of `id` as its frames. */
function encode(kind, id, body) {
	const frames = [];
	for (let at = 0; at === 0 || at < body.length; at += PIECE) {
		const part = body.subarray(at, at + PIECE);
		const frame = Buffer.alloc(9 + part.length);
		frame.writeUInt32LE(part.length + 5, 0);
		frame[4] = at + PIECE < body.length ? kind | MORE : kind;
		frame.writeUInt32LE(id, 5);
		part.copy(frame, 9);
		frames.push(frame);
	}
	return Buffer.concat(frames);
}

export class Driver {
	#child;
	#buffer = Buffer.alloc(0);
	#parts = new Map();
	#waiting = new Map();
	#bytes = new Map();
	#next = 1;
	/** The first message's fields. */
	hello;
	/** Its exit code, once it ended. */
	ended;

	/** `path` run with `args`: the driver, or a command that runs it elsewhere (`ssh host driver`). */
	constructor(path, env = process.env, args = []) {
		this.#child = spawn(path, args, { stdio: ["pipe", "pipe", "inherit"], env });
		this.hello = new Promise((resolve) => {
			this.#waiting.set(0, { resolve, reject: resolve });
		});
		this.ended = new Promise((resolve) => this.#child.once("exit", (code) => resolve(code)));
		this.#child.stdout.on("data", (chunk) => this.#push(chunk));
	}

	#push(chunk) {
		this.#buffer = Buffer.concat([this.#buffer, chunk]);
		while (this.#buffer.length >= 4) {
			const length = this.#buffer.readUInt32LE(0);
			assert.ok(length >= 5 && length <= 1 << 20, `a frame of ${length} bytes`);
			if (this.#buffer.length < length + 4) return;
			const kind = this.#buffer[4];
			const id = this.#buffer.readUInt32LE(5);
			const body = this.#buffer.subarray(9, length + 4);
			this.#buffer = this.#buffer.subarray(length + 4);
			const key = `${kind & ~MORE} ${id}`;
			const parts = [...(this.#parts.get(key) ?? []), Buffer.from(body)];
			if (kind & MORE) {
				this.#parts.set(key, parts);
				continue;
			}
			this.#parts.delete(key);
			this.#take(kind, id, Buffer.concat(parts));
		}
	}

	#take(kind, id, body) {
		if (kind === KIND.bytes) {
			this.#bytes.set(id, body);
			return;
		}
		const waiting = this.#waiting.get(id);
		assert.ok(waiting, `an answer of kind ${kind} to ${id}, which nobody asked`);
		this.#waiting.delete(id);
		const fields = JSON.parse(body.toString("utf8"));
		const bytes = this.#bytes.get(id);
		this.#bytes.delete(id);
		if (kind === KIND.failure) waiting.reject(Object.assign(new Error(fields.message), fields));
		else waiting.resolve(bytes === undefined ? fields : { ...fields, bytes });
	}

	/** Sends request `fields`; answers its id and the answer to come. */
	send(fields) {
		const id = this.#next++;
		const answer = new Promise((resolve, reject) => this.#waiting.set(id, { resolve, reject }));
		this.#child.stdin.write(encode(KIND.request, id, Buffer.from(JSON.stringify(fields))));
		return { id, answer };
	}

	ask(fields) {
		return this.send(fields).answer;
	}

	end() {
		this.#child.stdin.end();
	}
}

/** The failure a request ends with; it fails the test where the request is answered. */
export async function refused(driver, fields) {
	try {
		const answer = await driver.ask(fields);
		assert.fail(`${JSON.stringify(fields)} was answered: ${JSON.stringify(answer).slice(0, 300)}`);
	} catch (error) {
		if (error.code === "ERR_ASSERTION") throw error;
		return error;
	}
}
