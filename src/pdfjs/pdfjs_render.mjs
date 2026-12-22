import fs from "fs";
import path from "path";
import readline from "readline";
import { AnnotationMode, getDocument } from "pdfjs-dist/legacy/build/pdf.mjs";

function parseArgs(argv) {
    const [pdfPath, outputRoot, scale, ...rest] = argv;
    if (!pdfPath || !outputRoot || !scale) {
        throw new Error("usage: pdfjs_render.mjs --serve | <pdf> <output dir> <scale> [--pages 1,3] [--password pw] [--no-annotations]");
    }
    const args = { pdfPath, outputRoot, scale: parseFloat(scale), pages: null, password: undefined, annotations: true };
    for (let i = 0; i < rest.length; i++) {
        switch (rest[i]) {
            case "--pages":
                args.pages = rest[++i].split(",").map((p) => parseInt(p, 10));
                break;
            case "--password":
                args.password = rest[++i];
                break;
            case "--no-annotations":
                args.annotations = false;
                break;
            default:
                throw new Error(`unknown argument ${rest[i]}`);
        }
    }
    return args;
}

function parseRequest(line) {
    const fields = line.split("\t");
    if (fields.length !== 7) {
        throw new Error("malformed request");
    }
    const [, pdfPath, outputRoot, scale, pages, annotations, password] = fields;
    return {
        pdfPath,
        outputRoot,
        scale: parseFloat(scale),
        pages: pages === "all" ? null : pages.split(",").map((p) => parseInt(p, 10)),
        annotations: annotations === "1",
        password: password === "" ? undefined : Buffer.from(password, "hex").toString("utf8"),
    };
}

async function renderPDF(args) {
    const data = new Uint8Array(fs.readFileSync(args.pdfPath));
    const loadingTask = getDocument({
        data,
        password: args.password,
        cMapUrl: "node_modules/pdfjs-dist/cmaps/",
        cMapPacked: true,
        standardFontDataUrl: "node_modules/pdfjs-dist/standard_fonts/",
    });

    try {
        const pdfDocument = await loadingTask.promise;
        const canvasFactory = pdfDocument.canvasFactory;
        const pages = args.pages ?? Array.from({ length: pdfDocument.numPages }, (_, i) => i + 1);
        const failed = [];

        for (const pageNum of pages) {
            let page;
            let canvasAndContext;
            try {
                page = await pdfDocument.getPage(pageNum);
                const viewport = page.getViewport({ scale: args.scale });
                canvasAndContext = canvasFactory.create(viewport.width, viewport.height);
                await page.render({
                    canvasContext: canvasAndContext.context,
                    viewport,
                    annotationMode: args.annotations ? AnnotationMode.ENABLE : AnnotationMode.DISABLE,
                }).promise;
                const image = canvasAndContext.canvas.toBuffer("image/png");
                fs.writeFileSync(path.join(args.outputRoot, `page-${pageNum}.png`), image);
            } catch (reason) {
                failed.push([pageNum, message(reason)]);
            } finally {
                page?.cleanup();
                if (canvasAndContext) {
                    canvasFactory.destroy(canvasAndContext);
                }
            }
        }
        return failed;
    } finally {
        await loadingTask.destroy();
    }
}

function message(reason) {
    return String(reason?.message ?? reason);
}

function escape(text) {
    return text.replaceAll("\\", "\\\\").replaceAll("\n", "\\n").replaceAll("\r", "").replaceAll("\t", " ");
}

async function serve(write) {
    const lines = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
    for await (const line of lines) {
        const id = line.split("\t", 1)[0];
        let reply = "";
        try {
            for (const [page, reason] of await renderPDF(parseRequest(line))) {
                reply += `page ${id} ${page} ${escape(reason)}\n`;
            }
            reply += `done ${id}\n`;
        } catch (reason) {
            reply = `fail ${id} ${escape(message(reason))}\n`;
        }
        write(reply);
    }
}

if (process.argv[2] === "--serve") {
    const write = process.stdout.write.bind(process.stdout);
    process.stdout.write = process.stderr.write.bind(process.stderr);
    console.log = console.error;
    await serve(write);
} else {
    try {
        const failed = await renderPDF(parseArgs(process.argv.slice(2)));
        if (failed.length > 0) {
            throw new Error(failed.map(([page, reason]) => `page ${page}: ${reason}`).join("\n"));
        }
    } catch (reason) {
        console.error(message(reason));
        process.exitCode = 1;
    }
}
