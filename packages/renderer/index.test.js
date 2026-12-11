import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { join } from "node:path";
import { Renderer } from "./index.js";

const here = fileURLToPath(new URL(".", import.meta.url));
const root = join(here, "..", "..");

function loadWasm() {
    for (const path of [process.env.PLUSRENDERER_WASM, join(here, "plusrenderer.wasm"), join(root, "target", "wasm32-unknown-unknown", "wasm", "plusrenderer_ffi.wasm")]) {
        if (!path || !existsSync(path)) continue;
        const module = new WebAssembly.Module(readFileSync(path));
        if (WebAssembly.Module.exports(module).some((entry) => entry.name === "cape_add_glow")) {
            return new WebAssembly.Instance(module, {}).exports;
        }
    }
    return null;
}

const wasm = loadWasm();
const wasmTest = wasm ? test : test.skip;

function renderer() {
    const uploads = [];
    const gl = {
        TEXTURE_2D: 1, RGBA: 2, UNSIGNED_BYTE: 3,
        createTexture: () => ({}),
        bindTexture() {},
        texParameteri() {},
        texImage2D: (...args) => uploads.push(args),
    };
    const r = Object.create(Renderer.prototype);
    Object.assign(r, { gl, wasm, handle: wasm.renderer_new(), textures: [] });
    return { r, uploads };
}

const image = (width, height, pixel) => ({ width, height, data: Uint8ClampedArray.from({ length: width * height * 4 }, (_, i) => pixel[i % 4]) });

wasmTest("bundleParts picks the cape's glow apart from its texture", () => {
    const { r } = renderer();
    const paths = ["a_glow.png", "cape.png", "cape.sheet"];
    assert.deepEqual(r.bundleParts(paths), [-1, -1, 0, 2, -1]);
    assert.deepEqual(r.bundleParts(paths, true), [-1, -1, 1, 2, 0]);
    assert.deepEqual(r.bundleParts(["cape_glow.png", "cape.png", "metadata.json"], true), [-1, 2, 1, -1, 0]);
});

wasmTest("loadCape adds the glow to the still and every sheet frame", () => {
    const { r, uploads } = renderer();
    const black = [0, 0, 0, 255];
    const glow = image(64, 32, [40, 220, 90, 255]);

    r.loadCape(0, image(64, 32, black), null, "", glow);
    const still = uploads.at(-1).at(-1);
    assert.equal(uploads.at(-1)[3], 64);
    assert.deepEqual([...still.subarray(0, 4)], [40, 220, 90, 255]);

    r.loadCape(0, image(64, 32, black), image(64, 96, black), "cape.sheet", glow);
    const sheet = uploads.at(-1).at(-1);
    assert.equal(sheet.length, 64 * 96 * 4);
    for (let i = 0; i < sheet.length; i += 4) assert.deepEqual([...sheet.subarray(i, i + 4)], [40, 220, 90, 255]);

    const base = image(64, 32, black);
    r.loadCape(0, base, null, "", image(32, 16, [255, 255, 255, 255]));
    assert.equal(uploads.at(-1).at(-1), base.data, "a glow of another size is left off");
    r.loadCape(0, base, null, "");
    assert.equal(uploads.at(-1).at(-1), base.data);
});
