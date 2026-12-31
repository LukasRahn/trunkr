// The numbers a page's chart reads out of its table (crates/chat/src/page/own.js), as agents write them.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

const own = readFileSync(new URL("../crates/chat/src/page/own.js", import.meta.url), "utf8");
const part = own.slice(own.indexOf("const NONE ="), own.indexOf("const words ="));
const numbers = new Function(`"use strict";${part}return numbers;`)();
const values = (...texts) => numbers(texts)?.map((one) => one.value);

test("numbers are read as they are written, with their thousands and their marks", () => {
  assert.deepEqual(values("12,400", "987", "1,020.5"), [12400, 987, 1020.5]);
  assert.deepEqual(values("1.2M", "340k", "$ 5"), [1.2e6, 340e3, 5]);
  assert.deepEqual(values("+12 %", "\u22124 %", "-9 %", "3.5 %"), [12, -4, -9, 3.5]);
  assert.deepEqual(values("12,5 %", "1.250,75 %"), [12.5, 1250.75]);
  assert.deepEqual(values("12 400", "9'870", "12\u202f000"), [12400, 9870, 12000]);
  assert.deepEqual(values("31", "", "\u2013", "n/a", "4"), [31, null, null, null, 4]);
});

test("a dot between thousands is none before decimals", () => {
  assert.deepEqual(values("1.240.000 \u20ac", "610.500 \u20ac"), [1240000, 610500]);
  assert.deepEqual(values("1.240", "987"), [1240, 987]);
  assert.deepEqual(values("12.400", "19.870"), [12400, 19870]);
  assert.deepEqual(values("2.500 \u20ac", "1.900 \u20ac"), [2500, 1900]);
  assert.deepEqual(values("1.234 s", "12.345 s"), [1.234, 12.345]);
  assert.deepEqual(values("0.123", "1.234"), [0.123, 1.234]);
  assert.deepEqual(values("1.234", "2.345"), [1.234, 2.345]);
  assert.deepEqual(values("98.6", "101.250"), [98.6, 101.25]);
  // An axis writes its numbers the same way.
  assert.deepEqual([numbers(["1.240", "987"]).comma, numbers(["1,240", "987"]).comma], [true, false]);
});

test("what is no number makes no chart", () => {
  assert.equal(values("The till", "The bar"), undefined);
  assert.equal(values("3 of 12", "4"), undefined);
  assert.equal(values("", "-"), undefined);
});

test("what stands around a number stays with it", () => {
  const [one] = numbers(["\u20ac 1,240 net", "\u20ac 88"]);
  assert.deepEqual([one.before, one.after, one.text], ["\u20ac ", " net", "\u20ac 1,240 net"]);
});
