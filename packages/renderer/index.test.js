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
    const calls = [];
    let bound;
    const gl = {
        TEXTURE_2D: 1, RGBA: 2, UNSIGNED_BYTE: 3, TRIANGLES: 4, UNSIGNED_SHORT: 5, SRC_ALPHA: 6, ONE: 7,
        ONE_MINUS_SRC_ALPHA: 8, ARRAY_BUFFER: 9, ELEMENT_ARRAY_BUFFER: 10, COLOR_BUFFER_BIT: 11, DYNAMIC_DRAW: 12,
        createTexture: () => ({}),
        deleteTexture: (texture) => calls.push(["delete", texture]),
        bindTexture: (_, texture) => (bound = texture),
        texParameteri() {},
        texImage2D: (...args) => uploads.push({ texture: bound, args }),
        viewport() {}, clearColor() {}, clear() {}, bindVertexArray() {}, bindBuffer() {}, bufferData() {},
        useProgram() {}, uniform2f() {},
        uniform1i: (_, value) => calls.push(["glow", value]),
        blendFunc: (...args) => calls.push(["blend", ...args]),
        blendFuncSeparate: (...args) => calls.push(["blend", ...args]),
        drawElements: () => calls.push(["draw", bound]),
    };
    const r = Object.create(Renderer.prototype);
    const canvas = { clientWidth: 64, clientHeight: 64, width: 0, height: 0 };
    Object.assign(r, { canvas, gl, wasm, handle: wasm.renderer_new(), textures: [], glows: [], attributes: {} });
    return { r, uploads, calls };
}

const image = (width, height, pixel) => ({ width, height, data: Uint8ClampedArray.from({ length: width * height * 4 }, (_, i) => pixel[i % 4]) });

wasmTest("bundleParts picks the cape's glow apart from its texture", () => {
    const { r } = renderer();
    const paths = ["a_glow.png", "cape.png", "cape.sheet"];
    assert.deepEqual(r.bundleParts(paths), [-1, -1, 0, 2, -1]);
    assert.deepEqual(r.bundleParts(paths, true), [-1, -1, 1, 2, 0]);
    assert.deepEqual(r.bundleParts(["cape_glow.png", "cape.png", "metadata.json"], true), [-1, 2, 1, -1, 0]);
});

wasmTest("loadCape keeps the glow its own texture, stacked down a sheet", () => {
    const { r, uploads } = renderer();
    const still = image(64, 32, [0, 0, 0, 255]);
    const glow = image(64, 32, [40, 220, 90, 255]);

    r.loadCape(0, still, null, "", glow);
    assert.equal(uploads.at(-2).args.at(-1), still.data);
    assert.equal(uploads.at(-1).args.at(-1), glow.data);
    assert.equal(uploads.at(-1).texture, r.glows[0]);

    const sheet = image(64, 96, [0, 0, 0, 255]);
    r.loadCape(0, still, sheet, "cape.sheet", glow);
    assert.equal(uploads.at(-2).args.at(-1), sheet.data);
    const stacked = uploads.at(-1).args.at(-1);
    assert.equal(stacked.length, sheet.data.length);
    for (let i = 0; i < stacked.length; i += 4) assert.deepEqual([...stacked.subarray(i, i + 4)], [40, 220, 90, 255]);

    r.loadCape(0, still, null, "", image(32, 16, [255, 255, 255, 255]));
    assert.equal(r.glows[0], undefined, "a glow of another size is left off");
    r.loadCape(0, still, null, "", glow);
    r.loadElytra(0, still, null, "");
    assert.equal(r.glows[0], undefined, "the elytra has no glow layer");
});

wasmTest("draw adds the glow unlit after the cape it covers", () => {
    const { r, calls } = renderer();
    r.loadPlayer(0, false);
    r.setTexture(0, image(64, 64, [0, 0, 0, 255]));
    r.loadCape(1, image(64, 32, [0, 0, 0, 255]), null, "", image(64, 32, [40, 220, 90, 255]));
    r.setLightLevel(0);
    calls.length = 0;
    r.draw({ yaw: 180, pitch: 0, distance: 60, targetY: 16 }, 0);

    const at = calls.findIndex(([kind, texture]) => kind === "draw" && texture === r.glows[1]);
    assert.ok(at > 0, "the glow is drawn");
    assert.deepEqual(calls[at - 1], ["blend", 6, 7, 7, 7]);
    assert.deepEqual(calls[at - 2], ["glow", 1]);
    assert.deepEqual(calls[at - 3], ["draw", r.textures[1]]);
    assert.deepEqual(calls.slice(at + 1, at + 3), [["blend", 6, 8], ["glow", 0]]);
});
