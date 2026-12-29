// Checks a built Linux driver: it is one static file (it asks for no dynamic loader), starts, says its version, answers
// over its protocol with or without a desktop, and ends with its input.
//
//   node scripts/check-driver-linux.mjs <its file> [the version it has to be, a download's tag]

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { Driver } from "./driver-client.mjs";

const [file, wanted] = process.argv.slice(2);
if (!file) {
	console.error("usage: node scripts/check-driver-linux.mjs <driver> [version]");
	process.exit(2);
}

// An ELF file whose program headers name no interpreter runs without a C library of the computer's.
const elf = readFileSync(file);
assert.equal(elf.toString("latin1", 1, 4), "ELF", "an ELF file");
assert.equal(elf[4], 2, "64-bit");
const headers = Number(elf.readBigUInt64LE(32));
const size = elf.readUInt16LE(54);
const count = elf.readUInt16LE(56);
for (let at = 0; at < count; at++) {
	const type = elf.readUInt32LE(headers + at * size);
	assert.notEqual(type, 3, "it asks for a dynamic loader (PT_INTERP): it would need the computer's C library");
}

const driver = new Driver(file);
const timer = setTimeout(() => {
	console.error("the driver did not answer within 60 s");
	process.exit(1);
}, 60_000);
const hello = await driver.hello;
assert.equal(hello.protocol, 2);
assert.equal(hello.system, "linux");
const source = readFileSync(new URL("../driver-linux/src/wire.rs", import.meta.url), "utf8");
assert.equal(hello.version, source.match(/DRIVER: &str = "([^"]+)"/)?.[1]);
if (wanted !== undefined) assert.equal(hello.version, wanted);
const status = await driver.ask({ do: "status" });
assert.equal(status.system, "linux");
assert.equal(typeof status.signedIn, "boolean");
assert.equal(typeof status.locked, "boolean");
assert.ok(Array.isArray(status.permissions));
driver.end();
const code = await driver.ended;
clearTimeout(timer);
assert.equal(code, 0);
console.log(`ok: ${hello.version}`, status);
