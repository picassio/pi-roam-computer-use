// The Linux driver's own scenarios, beyond the protocol's (scripts/conformance.mjs): a locked screen still read and never
// acted on, a picture of a window that another covers, and a Wayland desktop refused. Run by driver-linux/test/linux.sh in
// a desktop without a window manager, where windows lie on each other: the fixture's "Conformance" under its red "Front",
// with a stand-in screen saver (screensaver.py) that locks on a line in $SCREENSAVER_INPUT.
//
//   node driver-linux/test/linux.mjs <the driver's file>

import assert from "node:assert/strict";
import { appendFileSync } from "node:fs";
import { after, before, test } from "node:test";
import { inflateSync } from "node:zlib";
import { Driver, refused } from "../../scripts/driver-client.mjs";

const file = process.argv[2];
const app = { app: "conformance", window: "Conformance" };
let driver;

before(async () => {
	driver = new Driver(file);
	await driver.hello;
});

after(() => driver?.end());

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** Tells the stand-in screen saver to lock or unlock, and waits until the driver's last look at it is old. */
async function screen(word) {
	appendFileSync(process.env.SCREENSAVER_INPUT, `${word}\n`);
	await sleep(700);
}

/** The red, green and blue of every pixel of a PNG as the driver makes them: 8 bits, RGB, not interlaced. */
function pixels(png) {
	const width = png.readUInt32BE(16);
	const height = png.readUInt32BE(20);
	assert.deepEqual([png[24], png[25], png[28]], [8, 2, 0], "8-bit RGB, not interlaced");
	const chunks = [];
	for (let at = 8; at < png.length; ) {
		const length = png.readUInt32BE(at);
		if (png.toString("latin1", at + 4, at + 8) === "IDAT") chunks.push(png.subarray(at + 8, at + 8 + length));
		at += length + 12;
	}
	const raw = inflateSync(Buffer.concat(chunks));
	const row = width * 3;
	const out = Buffer.alloc(row * height);
	for (let y = 0; y < height; y++) {
		const filter = raw[y * (row + 1)];
		const line = raw.subarray(y * (row + 1) + 1, (y + 1) * (row + 1));
		for (let x = 0; x < row; x++) {
			const left = x >= 3 ? out[y * row + x - 3] : 0;
			const up = y > 0 ? out[(y - 1) * row + x] : 0;
			const corner = x >= 3 && y > 0 ? out[(y - 1) * row + x - 3] : 0;
			const guess = left + up - corner;
			const nearest =
				Math.abs(guess - left) <= Math.abs(guess - up) && Math.abs(guess - left) <= Math.abs(guess - corner)
					? left
					: Math.abs(guess - up) <= Math.abs(guess - corner)
						? up
						: corner;
			const by = [0, left, up, (left + up) >> 1, nearest][filter];
			out[y * row + x] = (line[x] + by) & 0xff;
		}
	}
	return { width, height, out };
}

/** How much of a picture is red. */
function redShare(png) {
	const { out } = pixels(png);
	let red = 0;
	for (let at = 0; at < out.length; at += 3) {
		if (out[at] > 200 && out[at + 1] < 60 && out[at + 2] < 60) red++;
	}
	return red / (out.length / 3);
}

test("a window covered by another is pictured as it is, not as what covers it", async () => {
	const { apps } = await driver.ask({ do: "apps" });
	const place = (name) => apps.find((one) => one.app === name).windows[0].at;
	const [a, b] = [place("conformance"), place("front")];
	assert.ok(
		a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3],
		"the windows overlap",
	);
	const covered = await driver.ask({ do: "screenshot", ...app });
	const front = await driver.ask({ do: "screenshot", app: "front" });
	assert.ok(redShare(front.bytes) > 0.5, `Front is red: ${redShare(front.bytes)}`);
	assert.ok(redShare(covered.bytes) < 0.05, `Conformance shows nothing of Front: ${redShare(covered.bytes)}`);
});

test("what a pop-up button or a menu would open is listed without opening it", async () => {
	const colours = await driver.ask({ do: "press", ...app, label: "Colour" });
	assert.equal(colours.did, "listed");
	assert.deepEqual(
		colours.menu.map((row) => row.item),
		["Red", "Green", "Blue"],
	);
	const file = await driver.ask({ do: "press", ...app, label: "File", role: "MenuItem" });
	assert.deepEqual(file.menu, [{ item: "Clear", disabled: false }]);
	assert.match((await driver.ask({ do: "close_menu", ...app })).did, /^nothing/);
});

test("in the background a key is done through the field with the focus, or needs mayDisturb", async () => {
	const name = { ...app, label: "Name" };
	// No window manager: no window ever had the keyboard, so nothing in it has the focus.
	assert.equal((await refused(driver, { do: "key", ...app, key: "x" })).code, "no_focus");
	await driver.ask({ do: "type", ...name, text: "abc", replace: true });
	const all = await driver.ask({ do: "key", ...name, key: "ctrl+a" });
	assert.deepEqual(all.selection, [0, 3]);
	await driver.ask({ do: "key", ...name, key: "x" });
	await driver.ask({ do: "key", ...name, key: "left" });
	await driver.ask({ do: "key", ...name, key: "y" });
	const field = (await driver.ask({ do: "tree", ...app, label: "Name", role: "TextField" })).elements[0];
	assert.equal(field.value, "yx");
	const enter = await driver.ask({ do: "key", ...name, key: "Return" });
	assert.equal(enter.focus.label, "Name");
	const shout = { ...app, label: "Shout", role: "CheckBox" };
	const spaced = await driver.ask({ do: "key", ...shout, key: "space" });
	assert.equal(spaced.focus.value, "1");
	await driver.ask({ do: "key", ...shout, key: "space" });
	const away = await refused(driver, { do: "key", ...name, key: "Escape" });
	assert.equal(away.code, "may_disturb");
});

test("a password field tells its length, never its text", async () => {
	await driver.ask({ do: "type", ...app, label: "Secret", text: "hunter2", replace: true });
	const secret = (await driver.ask({ do: "tree", ...app, label: "Secret", role: "TextField" })).elements[0];
	assert.equal(secret.value, undefined);
	assert.equal(secret.valueLength, 7);
});

test("with mayDisturb a key is typed into the element named, and the focus is put back", async () => {
	const sent = await driver.ask({ do: "key", ...app, key: "q", label: "Notes", mayDisturb: true });
	const notes = (await driver.ask({ do: "tree", ...app, label: "Notes" })).elements[0];
	assert.equal(notes.value, "q");
	assert.equal(sent.surroundings.after.keyboard, sent.surroundings.before.keyboard);
});

test("a locked screen is still read, marked locked, and never acted on", async () => {
	assert.equal((await driver.ask({ do: "status" })).locked, false);
	await screen("lock");
	try {
		const status = await driver.ask({ do: "status" });
		assert.equal(status.locked, true);
		const apps = await driver.ask({ do: "apps" });
		assert.equal(apps.locked, true);
		const tree = await driver.ask({ do: "tree", ...app, label: "Greet" });
		assert.equal(tree.locked, true);
		assert.equal(tree.elements[0].label, "Greet");
		const shot = await driver.ask({ do: "screenshot", ...app });
		assert.equal(shot.locked, true);
		assert.equal(shot.mimeType, "image/png");
		for (const action of [
			{ do: "press", label: "Greet" },
			{ do: "type", label: "Name", text: "x" },
			{ do: "key", key: "End" },
			{ do: "scroll", dy: 10 },
			{ do: "click", label: "Greet", mayDisturb: true },
			{ do: "close_menu" },
		]) {
			const error = await refused(driver, { ...app, ...action });
			assert.equal(error.code, "locked", `${action.do}: ${error.code} ${error.message}`);
		}
		assert.equal(
			(await refused(driver, { do: "type", ...app, label: "Greeting nowhere", text: "x" })).code,
			"locked",
		);
	} finally {
		await screen("unlock");
	}
	const pressed = await driver.ask({ do: "press", ...app, label: "Greet" });
	assert.equal(pressed.locked, undefined);
});

test("a Wayland desktop is said to be one, and nothing is done there", async () => {
	const wayland = new Driver(file, { ...process.env, WAYLAND_DISPLAY: "wayland-0" });
	try {
		const status = await wayland.ask({ do: "status" });
		assert.equal(status.session, "wayland");
		assert.match(status.problem, /Wayland/);
		assert.equal(status.signedIn, false);
		const error = await refused(wayland, { do: "apps" });
		assert.equal(error.code, "unsupported");
		assert.match(error.message, /Wayland/);
	} finally {
		wayland.end();
	}
});

test("without a desktop at all, every request but status says why", async () => {
	const none = new Driver(file, { PATH: process.env.PATH, HOME: "/nonexistent", DISPLAY: "" });
	try {
		const status = await none.ask({ do: "status" });
		assert.equal(status.signedIn, false);
		assert.equal(status.locked, false);
		assert.match(status.problem, /display/);
		assert.equal(typeof (await none.ask({ do: "ping" })).at, "number");
		assert.equal((await refused(none, { do: "apps" })).code, "no_desktop");
		assert.equal((await refused(none, { do: "press", ...app, label: "Greet" })).code, "no_desktop");
	} finally {
		none.end();
	}
});
