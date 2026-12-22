import { readdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { promisify } from "node:util";
import { brotliCompress, constants, gzip } from "node:zlib";
import type { Plugin } from "vite";

const TEXT_FILE = /\.(js|css|html|svg|json|webmanifest|txt)$/;
/** Below this the headers outweigh the saving. */
const MIN_BYTES = 1024;

const brotli = promisify(brotliCompress);
const gzipped = promisify(gzip);

/**
 * Leaves a `.br` and a `.gz` next to every text file of the build. The server hands those out as
 * they are (`ServeDir::precompressed_br`), so pages arrive at their smallest at no cost per request.
 */
export function precompress(): Plugin {
  let outDir = "";
  return {
    name: "vantyr-precompress",
    apply: "build",
    configResolved(config) {
      outDir = path.resolve(config.root, config.build.outDir);
    },
    async closeBundle() {
      const files = await readdir(outDir, { recursive: true });
      await Promise.all(
        files
          .filter((file) => TEXT_FILE.test(file))
          .map(async (file) => {
            const target = path.join(outDir, file);
            const source = await readFile(target);
            if (source.length < MIN_BYTES) return;
            const [br, gz] = await Promise.all([
              brotli(source, { params: { [constants.BROTLI_PARAM_SIZE_HINT]: source.length } }),
              gzipped(source, { level: 9 }),
            ]);
            await Promise.all([writeFile(`${target}.br`, br), writeFile(`${target}.gz`, gz)]);
          }),
      );
    },
  };
}
