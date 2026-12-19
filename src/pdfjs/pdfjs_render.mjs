import fs from "fs";
import path from "path";
import { AnnotationMode, getDocument } from "pdfjs-dist/legacy/build/pdf.mjs";

function parseArgs(argv) {
    const [pdfPath, outputRoot, scale, ...rest] = argv;
    if (!pdfPath || !outputRoot || !scale) {
        throw new Error("usage: pdfjs_render.mjs <pdf> <output dir> <scale> [--pages 1,3] [--password pw] [--no-annotations]");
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

async function renderPDF(args) {
    const data = new Uint8Array(fs.readFileSync(args.pdfPath));
    const pdfDocument = await getDocument({
        data,
        password: args.password,
        cMapUrl: "node_modules/pdfjs-dist/cmaps/",
        cMapPacked: true,
        standardFontDataUrl: "node_modules/pdfjs-dist/standard_fonts/",
    }).promise;
    const canvasFactory = pdfDocument.canvasFactory;
    const pages = args.pages ?? Array.from({ length: pdfDocument.numPages }, (_, i) => i + 1);
    const failed = [];

    for (const pageNum of pages) {
        try {
            const page = await pdfDocument.getPage(pageNum);
            const viewport = page.getViewport({ scale: args.scale });
            const canvasAndContext = canvasFactory.create(viewport.width, viewport.height);
            await page.render({
                canvasContext: canvasAndContext.context,
                viewport,
                annotationMode: args.annotations ? AnnotationMode.ENABLE : AnnotationMode.DISABLE,
            }).promise;
            const image = canvasAndContext.canvas.toBuffer("image/png");
            fs.writeFileSync(path.join(args.outputRoot, `page-${pageNum}.png`), image);
            page.cleanup();
            canvasFactory.destroy(canvasAndContext);
        } catch (reason) {
            failed.push(`page ${pageNum}: ${reason}`);
        }
    }

    if (failed.length > 0) {
        throw new Error(failed.join("\n"));
    }
}

try {
    await renderPDF(parseArgs(process.argv.slice(2)));
} catch (reason) {
    console.error(String(reason?.message ?? reason));
    process.exitCode = 1;
}
