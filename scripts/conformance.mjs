// The protocol's scenarios (docs/protocol.md), the same for every driver: pi-phone runs them against the Linux driver and
// the Windows driver, each on its twin of the fixture app (driver-linux/test/fixture.py, driver-windows/test/fixture.ps1):
// a window "Conformance" with the same labels, roles and behaviour, behind another window "Front" that is in front.
//
//   node scripts/conformance.mjs <the driver's file> [--strip-env]
//
// --strip-env starts the driver without DISPLAY and the buses in its environment, as over SSH: it has to find the desktop
// by itself (Linux). Plain Node, no package: it runs wherever a driver does. pi-phone's fork (PP-693).

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { readFileSync } from "node:fs";
import { after, before, test } from "node:test";

const file = process.argv[2];
if (!file) {
	console.error("usage: node scripts/conformance.mjs <driver> [--strip-env]");
	process.exit(2);
}
const stripEnv = process.argv.includes("--strip-env");
const APP = "conformance";
const FRONT = "front";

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

/** A driver run as a child: requests out, answers in. */
class Driver {
	#child;
	#buffer = Buffer.alloc(0);
	#parts = new Map();
	#waiting = new Map();
	#bytes = new Map();
	#next = 1;
	hello;
	ended;

	constructor(path, env) {
		this.#child = spawn(path, [], { stdio: ["pipe", "pipe", "inherit"], env });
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
		else waiting.resolve({ ...fields, bytes });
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

/** The failure code a request ends with. */
async function refused(driver, fields) {
	try {
		const answer = await driver.ask(fields);
		assert.fail(`${JSON.stringify(fields)} was answered: ${JSON.stringify(answer).slice(0, 300)}`);
	} catch (error) {
		if (error.code === "ERR_ASSERTION") throw error;
		return error;
	}
}

const env = { ...process.env };
if (stripEnv) {
	for (const name of ["DISPLAY", "DBUS_SESSION_BUS_ADDRESS", "AT_SPI_BUS_ADDRESS", "XAUTHORITY", "WAYLAND_DISPLAY"]) {
		delete env[name];
	}
}

let driver;
let hello;
const app = { app: APP, window: "Conformance" };

before(async () => {
	driver = new Driver(file, env);
	hello = await driver.hello;
});

after(async () => {
	driver?.end();
});

/** The elements of the fixture's window that `fields` filter. */
async function elements(fields = {}) {
	return (await driver.ask({ do: "tree", ...app, ...fields })).elements;
}

async function one(label, role) {
	const found = (await elements({ label, role })).filter((element) => element.label === label);
	assert.equal(found.length, 1, `one ${role ?? "element"} "${label}": ${JSON.stringify(found)}`);
	return found[0];
}

test("hello: protocol 2, its version and system, its process", () => {
	assert.equal(hello.protocol, 2);
	assert.ok(["linux", "windows", "macos"].includes(hello.system), hello.system);
	assert.equal(typeof hello.pid, "number");
	const source = {
		linux: ["../driver-linux/src/wire.rs", /DRIVER: &str = "([^"]+)"/],
		windows: ["../driver-windows/src/wire.rs", /DRIVER: &str = "([^"]+)"/],
	}[hello.system];
	if (source) {
		const text = readFileSync(new URL(source[0], import.meta.url), "utf8");
		assert.equal(hello.version, text.match(source[1])?.[1]);
	}
});

test("status: the system, not locked, signed in, a list of permissions", async () => {
	const status = await driver.ask({ do: "status" });
	assert.equal(status.system, hello.system);
	assert.equal(status.locked, false);
	assert.ok(Array.isArray(status.permissions));
	assert.equal(status.problem, undefined, status.problem);
	if (hello.system !== "macos") assert.equal(status.signedIn, true);
});

test("ping answers the clock", async () => {
	assert.equal(typeof (await driver.ask({ do: "ping" })).at, "number");
});

test("a wrong request is refused with bad_request", async () => {
	assert.equal((await refused(driver, { do: "fly" })).code, "bad_request");
	assert.equal((await refused(driver, { do: "scroll", ...app, dy: 10_001 })).code, "bad_request");
	assert.equal((await refused(driver, { do: "tree", window: [1] })).code, "bad_request");
	assert.equal((await refused(driver, { do: "press", ...app })).code, "bad_request");
	assert.equal((await refused(driver, { do: "key", ...app, key: "hyper+q" })).code, "bad_request");
});

test("apps: the fixture with its window, the app in front marked", async () => {
	const { apps } = await driver.ask({ do: "apps" });
	const fixture = apps.find((one) => one.app.toLowerCase() === APP);
	assert.ok(fixture, `no ${APP} in ${apps.map((one) => one.app).join(", ")}`);
	assert.equal(fixture.inFront, false);
	assert.ok(fixture.windows.some((window) => window.title === "Conformance" && window.onScreen));
	const front = apps.find((one) => one.app.toLowerCase() === FRONT);
	assert.equal(front?.inFront, true, "the window Front is in front");
	const named = await driver.ask({ do: "apps", app: APP });
	assert.deepEqual(
		named.apps.map((one) => one.pid),
		[fixture.pid],
	);
	assert.equal((await refused(driver, { do: "apps", app: "no-such-app" })).code, "no_app");
	assert.equal((await refused(driver, { do: "tree", app: APP, window: "No such window" })).code, "no_window");
});

test("tree: roles named as on macOS, states, values, a password by its length", async () => {
	const all = await elements();
	const by = (role, label) => all.find((element) => element.role === role && element.label === label);
	for (const [role, label] of [
		["Button", "Greet"],
		["TextField", "Name"],
		["TextField", "Secret"],
		["CheckBox", "Shout"],
		["StaticText", "Nobody greeted yet"],
		["PopUpButton", "Colour"],
		["Button", "Off"],
	]) {
		assert.ok(by(role, label), `no ${role} "${label}" in ${JSON.stringify(all.map(({ role, label }) => [role, label]))}`);
	}
	assert.equal(by("CheckBox", "Shout").value, "0");
	assert.ok(by("TextField", "Secret").states?.includes("password"));
	assert.ok(by("Button", "Off").states?.includes("disabled"));
	assert.equal(by("PopUpButton", "Colour").value, "Red");
	for (const element of all) {
		assert.match(element.ref, /^e\d+$/);
		assert.equal(element.at.length, 4);
	}
	const window = (await driver.ask({ do: "tree", ...app, limit: 2 }));
	assert.equal(window.elements.length, 2);
	assert.ok(window.more > 0);
	assert.equal(window.window.title, "Conformance");
});

test("a ref names the same element in every read while it lives", async () => {
	const first = await one("Greet", "Button");
	const again = await one("Greet", "Button");
	assert.equal(again.ref, first.ref);
	const all = await elements();
	assert.equal(all.find((element) => element.label === "Greet").ref, first.ref);
});

test("type replaces a field's text, and says it arrived", async () => {
	const typed = await driver.ask({ do: "type", ...app, label: "Name", text: "Tuấn", replace: true });
	assert.equal(typed.arrived, "yes");
	assert.equal(typed.element.value, "Tuấn");
	assert.equal((await one("Name", "TextField")).value, "Tuấn");
	const more = await driver.ask({ do: "type", ...app, label: "Name", text: " Lê", replace: true });
	assert.equal(more.arrived, "yes");
	await driver.ask({ do: "type", ...app, label: "Name", text: "Tuấn", replace: true });
});

test("press, and see what changed", async () => {
	const pressed = await driver.ask({ do: "press", ...app, label: "Greet", role: "Button", see: "changes" });
	assert.equal(pressed.element.label, "Greet");
	const words = [...pressed.changes.came, ...pressed.changes.changed].map((element) => element.label);
	assert.ok(words.includes("Hello, Tuấn!"), JSON.stringify(pressed.changes));
	assert.ok(!words.includes("Greet"), JSON.stringify(pressed.changes));
});

test("press a check box, and what follows from it", async () => {
	await driver.ask({ do: "press", ...app, label: "Shout", role: "CheckBox" });
	assert.equal((await one("Shout", "CheckBox")).value, "1");
	await driver.ask({ do: "press", ...app, label: "Greet" });
	await one("HELLO, TUẤN!", "StaticText");
	await driver.ask({ do: "press", ...app, label: "Shout", role: "CheckBox" });
	assert.equal((await one("Shout", "CheckBox")).value, "0");
});

test("several fit: ambiguous, with the candidates; a ref then picks one", async () => {
	const error = await refused(driver, { do: "press", ...app, label: "Again" });
	assert.equal(error.code, "ambiguous");
	assert.equal(error.candidates.length, 2);
	await driver.ask({ do: "press", ...app, ref: error.candidates[1].ref });
	await one("Pressed 1", "StaticText");
});

test("nothing fits: no_match; a disabled one: disabled", async () => {
	assert.equal((await refused(driver, { do: "press", ...app, label: "Nothing like this" })).code, "no_match");
	assert.equal((await refused(driver, { do: "press", ...app, label: "Off" })).code, "disabled");
	assert.equal((await refused(driver, { do: "press", ...app, ref: "e999999" })).code, "gone");
});

test("a password field takes text and tells only its length", async () => {
	const typed = await driver.ask({ do: "type", ...app, label: "Secret", text: "hunter2", replace: true });
	assert.equal(typed.arrived, "yes");
	const secret = await one("Secret", "TextField");
	assert.equal(secret.value, undefined);
	assert.equal(secret.valueLength, 7);
	assert.ok(secret.states.includes("password"));
});

test("an action leaves the surroundings as they were", async () => {
	const pressed = await driver.ask({ do: "press", ...app, label: "Greet" });
	const { before, after } = pressed.surroundings;
	assert.deepEqual(after, before);
	assert.equal(before.front.toLowerCase(), FRONT);
	assert.equal(pressed.raised, undefined);
});

test("the app in front is someone's: in_use", async () => {
	const error = await refused(driver, { do: "press", app: FRONT, label: "Greet" });
	assert.equal(error.code, "in_use");
});

test("a click needs mayDisturb", async () => {
	const error = await refused(driver, { do: "click", ...app, label: "Greet" });
	assert.equal(error.code, "may_disturb");
});

test("a key for an element without the focus: no_focus", async () => {
	const error = await refused(driver, { do: "key", ...app, key: "a", label: "Notes" });
	assert.equal(error.code, "no_focus");
});

test("keys of editing reach the field with the focus, in the background", async () => {
	await driver.ask({ do: "type", ...app, label: "Name", text: "Tuấn", replace: true });
	const end = await driver.ask({ do: "key", ...app, key: "End" });
	assert.equal(end.focus.label, "Name");
	await driver.ask({ do: "key", ...app, key: "x", count: 2 });
	assert.equal((await one("Name", "TextField")).value, "Tuấnxx");
	const back = await driver.ask({ do: "key", ...app, key: "backspace", count: 2 });
	assert.equal(back.focus.value, "Tuấn");
	assert.deepEqual(back.surroundings.after, back.surroundings.before);
});

test("a menu bar's item, by its path", async () => {
	await driver.ask({ do: "press", ...app, menu: "File > Clear" });
	await one("Cleared", "StaticText");
	assert.equal((await one("Name", "TextField")).value ?? "", "");
});

test("a pop-up button: its items listed, one chosen, without opening it", async () => {
	const listed = await driver.ask({ do: "press", ...app, label: "Colour" });
	assert.deepEqual(
		listed.menu.map((row) => row.item),
		["Red", "Green", "Blue"],
	);
	const chosen = await driver.ask({ do: "press", ...app, label: "Colour", choose: "Blue" });
	assert.equal(chosen.chose, "Blue");
	assert.equal((await one("Colour", "PopUpButton")).value, "Blue");
	assert.deepEqual(chosen.surroundings.after, chosen.surroundings.before);
});

test("scroll moves what scrolls", async () => {
	const before = await elements({ label: "Row 1" });
	assert.ok(before.some((element) => element.label === "Row 1"), JSON.stringify(before));
	await driver.ask({ do: "scroll", ...app, label: "Row 2", dy: 600 });
	const later = await elements({ label: "Row 1" });
	assert.ok(!later.some((element) => element.label === "Row 1"), JSON.stringify(later));
	assert.ok((await elements({ label: "Row " })).length > 0, "some rows are shown");
});

test("screenshot: a PNG of the window, smaller on request, of a region", async () => {
	const shot = await driver.ask({ do: "screenshot", ...app });
	assert.equal(shot.mimeType, "image/png");
	assert.equal(shot.bytes.subarray(1, 4).toString(), "PNG");
	assert.equal(shot.bytes.readUInt32BE(16), shot.width);
	assert.equal(shot.bytes.readUInt32BE(20), shot.height);
	const small = await driver.ask({ do: "screenshot", ...app, size: 100 });
	assert.equal(Math.max(small.width, small.height), 100);
	const part = await driver.ask({ do: "screenshot", ...app, region: [0, 0, 50, 40] });
	assert.deepEqual(part.region, [0, 0, 50, 40]);
	assert.deepEqual([part.width, part.height], [50, 40]);
});

test("cancel takes back a request that waits", async () => {
	const slow = driver.send({ do: "tree", ...app, offscreen: true });
	const waiting = driver.send({ do: "tree", ...app });
	const taken = waiting.answer.then(
		() => "answered",
		(error) => error.code,
	);
	await driver.ask({ do: "cancel", request: waiting.id });
	await slow.answer;
	assert.equal(await taken, "stopped");
	const none = await driver.ask({ do: "cancel", request: 99_999 });
	assert.equal(none.code, undefined);
});

test("the driver ends with its input", async () => {
	driver.end();
	const code = await Promise.race([driver.ended, new Promise((resolve) => setTimeout(() => resolve("still running"), 20_000))]);
	assert.notEqual(code, "still running");
});
